//! Asked before the session ends, always: Log Out, Restart and Shut Down, in the System Menu and in
//! the power menu. Super+Shift+E is asked by the power menu itself, which it opens with Log Out
//! chosen: from there it logs out at once, or opens this when something is unsaved. Nothing asks the
//! windows to close first. When a program says that it couldn't save something ([`unsaved`]) the card
//! says whose work would be lost. The card of the tray's quit (`trayquit`), in the middle of the
//! screen; Cancel is the default, Enter and Escape press it.
//!
//! Confirmed, it asks the compositor to end the session ([`hypr::end_session`]), or logind for the
//! others; a compositor that cannot (an older lume-comp) says why on the card, which stays open.

use std::cmp::Reverse;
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
/// What they are, three programs, and how many more there are.
const LINES_MAX: usize = 5;
/// The characters a line of the body has room for, with some to spare for wide ones.
const LINE_CHARS: usize = 34;
/// How often it is read again while the card is open: a program may save meanwhile.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// So often it asks again for a program that says another thing each time, then it does as it is
/// told: one whose reason changes by itself would keep the user here for ever. One that the card
/// didn't have as the button went down is always asked for.
const AGAIN_MAX: usize = 2;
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

const BODY: &str = "Open apps will close.\nUnsaved work will be lost.";
/// Over the programs, when there are more than one.
const SEVERAL: &str = "These couldn’t be saved:";
/// What a program says after the names of its files, see `unsaved`.
const COULDNT: &str = "couldn’t be saved.";

/// How the card lies on its screen: it grows with the text, up to so much from the sides.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fit {
    /// How much larger the text is; a smaller one leaves the card as it is.
    scale: f32,
    width: f32,
    height: f32,
    body_h: f32,
    /// The characters a line of the body has room for.
    chars: usize,
    /// The screen is too narrow for it: the text takes more lines.
    narrow: bool,
    /// And for two buttons in a row, whatever the card asks.
    stacked: bool,
    /// The body is longer than its room; the buttons are always there.
    scrolls: bool,
}

const SCREEN_GAP: f32 = 32.0;

impl Fit {
    fn new(lines: usize, scale: f32, screen: &Screen) -> Fit {
        let scale = scale.max(1.0);
        let base = card_w();
        let width = (base * scale).min(screen.width - 2.0 * SCREEN_GAP).max(1.0);
        let share = (width - 2.0 * PAD) / ((base - 2.0 * PAD) * scale);
        let narrow = share < 1.0;
        let chars = (LINE_CHARS as f32 * share).clamp(1.0, LINE_CHARS as f32) as usize;
        // «Shut Down Anyway» in SF Pro Text, the widest of the interface's fonts, and the least room
        // beside it: the new look's button always keeps its own.
        let (label, room) = if kit::nevoa() { (112.9, lume_ui::tokens::now().control.pad_x) } else { (115.6, 5.0) };
        let stacked = label * scale + 2.0 * room > (width - 2.0 * PAD - BUTTON_GAP) / 2.0;
        let buttons = if stacked { 2.0 * button_h() + BUTTON_GAP } else { button_h() };
        let more = if narrow { 2.0 } else { 1.0 };
        let around = CARD_H - TITLE_H - BODY_H - BUTTON_H + TITLE_H * scale * more + buttons;
        let whole = lines.max(LINES) as f32 * BODY_LINE * scale * more;
        let body_h = whole.min(screen.height - 2.0 * SCREEN_GAP - around).max(BODY_LINE);
        Fit { scale, width, height: around + body_h, body_h, chars, narrow, stacked, scrolls: narrow || body_h < whole }
    }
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

    /// The power actions that end the session, which are asked first; sleeping loses nothing.
    pub(super) fn of(action: PowerAction) -> Option<Way> {
        match action {
            PowerAction::Reboot => Some(Way::Restart),
            PowerAction::PowerOff => Some(Way::ShutDown),
            PowerAction::Suspend | PowerAction::Hibernate => None,
        }
    }
}

/// Logs out from the power menu that Super+Shift+E opened: the card only if something is unsaved.
pub(super) fn log_out_now(cx: &mut Cx<'_, '_>) {
    cx.send(Message::Surfaces(Event::Ipc("leave".into(), "now".into())));
}

/// Asks to leave this way, from another surface, which closes.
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

/// The programs with something in `now` that `before` didn't have. Two of the same text are two.
fn news(now: &[Unsaved], before: &[Unsaved]) -> Vec<String> {
    let of = |all: &[Unsaved], u: &Unsaved| all.iter().filter(|a| *a == u).count();
    let mut apps: Vec<String> = now.iter().filter(|u| of(now, u) > of(before, u)).map(|u| u.app.clone()).collect();
    apps.sort();
    apps.dedup();
    apps
}

/// What this program has to say.
fn of<'a>(all: &'a [Unsaved], app: &str) -> Vec<&'a str> {
    all.iter().filter(|u| u.app == app).map(|u| u.what.as_str()).collect()
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Asked for from another surface or the socket.
    Leave(Way),
    /// Log out, asked and answered elsewhere: the card opens only if something is unsaved.
    Straightaway,
    /// What is unsaved, before the session ends without the card.
    Straight(Vec<Unsaved>),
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
    /// How it lies on its screen, as it opened.
    fit: Option<Fit>,
    /// The programs it asked again for and that said another thing at each look since, each as often
    /// as it asked, see [`AGAIN_MAX`].
    again: Vec<String>,
    /// All that it asked again for, the last one last: they are named first.
    asked_for: Vec<String>,
    /// Read already: it opens as it is.
    ready: bool,
    /// What the card said as the button went down, and when.
    pressed: Option<(Instant, Vec<Unsaved>)>,
    /// What the user agreed to lose.
    accepted: Vec<Unsaved>,
    /// Since when it says that something more would be lost.
    worse_at: Option<Instant>,
    /// When it asked again: a button that was down by then says nothing.
    asked_at: Option<Instant>,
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

    fn width(&self, _shared: &Shared, screen: &Screen) -> f32 {
        self.fit_on(screen).width
    }

    /// The new look's buttons are taller, and the card with them.
    fn max_height(&self, screen: &Screen) -> f32 {
        self.fit_on(screen).height
    }

    fn on_open(&mut self, _shared: &Shared, screen: &Screen) -> Task<Msg> {
        let ready = std::mem::take(&mut self.ready);
        if !ready {
            *self = Self::default();
        }
        self.fit = Some(Fit::new(self.lines, text::scale(), screen));
        self.open = true;
        if ready {
            return Task::none();
        }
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
            Msg::Straightaway => return cosmic::task::future(async { Msg::Straight(read().await) }),
            Msg::Straight(unsaved) => {
                // The card is there, for Restart maybe: it asks.
                if !unsaved.is_empty() || self.open {
                    return self.update(Msg::First(Way::LogOut, unsaved), cx);
                }
                return cosmic::task::future(async { Msg::Ended(hypr::end_session().await) });
            }
            Msg::First(way, unsaved) => {
                if self.first(way, unsaved, Instant::now()) {
                    cx.open();
                }
            }
            Msg::Look => return cosmic::task::future(async { Msg::Now(look().await) }),
            Msg::Now(unsaved) => {
                if let Some(unsaved) = unsaved {
                    self.looked(unsaved, Instant::now());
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
                        // Asked for without the card: it opens to say so.
                        if !self.open && self.first(Way::LogOut, Vec::new(), Instant::now()) {
                            cx.open();
                        }
                        self.error = Some(err);
                    }
                }
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let fit = self.fit.unwrap_or_else(|| {
            let screen = Screen { name: String::new(), width: 1920.0, height: 1080.0, bar: true, focused: true };
            Fit::new(self.lines, text::scale(), &screen)
        });
        let title_h = TITLE_H * fit.scale * if fit.narrow { 2.0 } else { 1.0 };
        let title = container(
            text::emphasized(self.title(), Style::Headline)
                .line_height(TITLE_LINE)
                .wrapping(if fit.narrow { Wrapping::Word } else { Wrapping::None })
                .align_x(Horizontal::Center)
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .width(Length::Fill)
        .height(title_h)
        .center_x(Length::Fill)
        .center_y(title_h)
        .clip(true);

        let (said, color) = match &self.error {
            Some(err) => (format!("Couldn't log out: {err}"), look.danger),
            None => (self.body(fit.chars), look.fg_subtle),
        };
        let said = text::text(said, Style::Subheadline)
            .line_height(cosmic::iced::widget::text::LineHeight::Relative(1.3))
            // A name may be one long word.
            .wrapping(Wrapping::WordOrGlyph)
            .align_x(Horizontal::Center)
            .class(cosmic::style::Text::Color(color));
        let body: Element<'_, Msg> = if fit.scrolls {
            let said = container(said).width(Length::Fill).center_x(Length::Fill);
            widget::scrollable(said).width(Length::Fill).height(fit.body_h).into()
        } else {
            container(said)
                .width(Length::Fill)
                .height(fit.body_h)
                .center_x(Length::Fill)
                .center_y(fit.body_h)
                .clip(true)
                .into()
        };

        let on_press = (!self.asking).then_some(Msg::Confirm);
        let confirm = if !self.unsaved.is_empty() {
            destructive_button(look, self.way.anyway(), on_press)
        } else if self.all_saved() {
            neutral_button(look, self.way.verb(), on_press, false)
        } else {
            destructive_button(look, self.way.verb(), on_press)
        };
        let cancel = cancel_button(look, Msg::Cancel, true);
        let buttons: Element<'_, Msg> = if fit.stacked {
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
            body,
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

    /// `lume-bar msg leave log-out|restart|shut-down`, and `open logout`, which lume-comp and older
    /// scripts ask for: the same as the first.
    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        match (verb, arg) {
            ("leave", "log-out") | ("open" | "toggle", "logout") => Some(Msg::Leave(Way::LogOut)),
            ("leave", "now") => Some(Msg::Straightaway),
            ("leave", "restart") => Some(Msg::Leave(Way::Restart)),
            ("leave", "shut-down") => Some(Msg::Leave(Way::ShutDown)),
            _ => None,
        }
    }
}

impl LogOut {
    /// While it is open it stays as it opened, whatever is done to the text's size meanwhile.
    fn fit_on(&self, screen: &Screen) -> Fit {
        // What an earlier card had says nothing of one that opens before it is read.
        let lines = if self.ready { self.lines } else { 0 };
        self.fit.filter(|_| self.open).unwrap_or_else(|| Fit::new(lines, text::scale(), screen))
    }

    /// Asked to leave this way. Whether the card has to open: it isn't yet.
    fn first(&mut self, way: Way, unsaved: Vec<Unsaved>, now: Instant) -> bool {
        // Super+Shift+E with the card open, for Restart maybe: it says the new thing, as tall as
        // it is, and what the button does may be another thing now.
        let (open, fit) = (self.open, self.fit);
        let lines = if open { self.lines } else { lines_for(unsaved.len()) };
        *self = Self { way, lines, open, fit, ready: !open, ..Self::default() };
        // The click that chose it, made twice, is no answer; nor one meant for what an open card said.
        self.asked_at = Some(now);
        self.show(unsaved, now);
        !open
    }

    /// Read again while it is open. A program that says the same twice is not one that would keep
    /// the user here: it is asked for anew.
    fn looked(&mut self, unsaved: Vec<Unsaved>, now: Instant) {
        let before = &self.unsaved;
        self.again.retain(|app| of(&unsaved, app) != of(before, app));
        self.show(unsaved, now);
    }

    fn show(&mut self, mut unsaved: Vec<Unsaved>, now: Instant) {
        if !news(&unsaved, &self.unsaved).is_empty() {
            self.worse_at = Some(now);
        }
        self.was_unsaved |= !unsaved.is_empty();
        // The card doesn't name them all.
        unsaved.sort_by_key(|u| Reverse(self.asked_for.iter().rposition(|app| *app == u.app)));
        self.unsaved = unsaved;
    }

    /// The button was let go. Whether it counts: what is unsaved is then read once more.
    fn confirmed(&mut self, now: Instant) -> bool {
        // From the keyboard nothing went down.
        let (at, accepted) = self.pressed.take().unwrap_or_else(|| (now, self.unsaved.clone()));
        let soon = |t: Instant| at < t + READ_MIN;
        if self.asking || self.asked_at.is_some_and(soon) || self.worse_at.is_some_and(|w| at >= w && soon(w)) {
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
        let mut new = news(&unsaved, &self.accepted);
        new.retain(|app| {
            let asked = self.again.iter().filter(|a| *a == app).count();
            of(&unsaved, app).len() > of(&self.accepted, app).len() || asked < AGAIN_MAX
        });
        let more = !new.is_empty();
        self.asked_for.extend(new.iter().cloned());
        self.again.append(&mut new);
        self.show(unsaved, now);
        if more {
            // It asks anew, even if it said so a while ago: a quick second click is no answer.
            self.asked_at = Some(now);
        }
        self.asking = !more;
        !more
    }

    /// What the card warned about is saved meanwhile.
    fn all_saved(&self) -> bool {
        self.way != Way::LogOut && self.was_unsaved && self.unsaved.is_empty()
    }

    fn title(&self) -> String {
        let rest = if self.unsaved.is_empty() { "?" } else { " Without Saving?" };
        format!("{}{rest}", self.way.verb())
    }

    fn body(&self, chars: usize) -> String {
        if !self.unsaved.is_empty() {
            lost(&self.unsaved, self.lines.max(LINES), chars)
        } else if self.all_saved() {
            "Everything is saved now.".into()
        } else {
            BODY.into()
        }
    }
}

/// The lines [`lost`] wants for so many programs.
fn lines_for(programs: usize) -> usize {
    (programs + 1).clamp(LINES, LINES_MAX)
}

/// Whose work would be lost, in so many lines of so many characters: one in its own words, more as a
/// list, a line for each and one for how many more there are.
fn lost(unsaved: &[Unsaved], lines: usize, chars: usize) -> String {
    if let [only] = unsaved {
        return one(only, chars);
    }
    let room = lines.saturating_sub(1).max(1);
    let shown = if unsaved.len() <= room { unsaved.len() } else { room.saturating_sub(1).max(1) };
    let mut said = vec![SEVERAL.to_string()];
    said.extend(unsaved[..shown].iter().map(|u| of_several(u, chars)));
    match unsaved.len() - shown {
        0 => {}
        1 => said.push("and 1 more app".into()),
        n => said.push(format!("and {n} more apps")),
    }
    said.join("\n")
}

/// «Text Editor: “notes.txt” and 1 more», under [`SEVERAL`]. A long name loses its middle.
fn of_several(u: &Unsaved, chars: usize) -> String {
    let app = middle_out(&u.app, chars / 2);
    let room = chars.saturating_sub(app.chars().count() + 2);
    let Some((name, rest)) = u.what.strip_prefix('“').and_then(|w| w.split_once('”')) else {
        return format!("{app}: {}", middle_out(&u.what, room));
    };
    let more = rest.trim().trim_end_matches(COULDNT).trim();
    let more = if more.is_empty() { String::new() } else { format!(" {}", middle_out(more, room / 2)) };
    let name = middle_out(name, room.saturating_sub(2 + more.chars().count()));
    format!("{app}: “{name}”{more}")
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
        return format!("{app}:\n{}", middle_out(&u.what, LINE_CHARS));
    };
    let name = middle_out(name, chars.saturating_sub(app.chars().count() + ": “”".chars().count()));
    format!("{app}: “{name}”\n{}", middle_out(rest.trim(), LINE_CHARS))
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

    fn screen(width: f32, height: f32) -> Screen {
        Screen { name: "x".into(), width, height, bar: true, focused: true }
    }

    #[test]
    fn it_grows_with_the_text() {
        let desk = screen(1920.0, 1080.0);
        let one = Fit::new(1, 1.0, &desk);
        assert_eq!((one.width, one.height), (card_w(), CARD_H - BUTTON_H + button_h()));
        assert_eq!(Fit::new(1, 0.8, &desk), one);
        // Up to the largest that Settings has, 18 px; the buttons keep their height.
        for scale in [1.0, 1.03, 1.2, 1.385] {
            let fit = Fit::new(LINES_MAX, scale, &desk);
            assert_eq!(fit.width, card_w() * scale);
            assert_eq!(fit.body_h, LINES_MAX as f32 * BODY_LINE * scale);
            assert_eq!((fit.chars, fit.narrow, fit.stacked, fit.scrolls), (LINE_CHARS, false, false, false), "{scale}");
        }
    }

    #[test]
    fn it_stays_on_the_screen() {
        let narrow = Fit::new(1, 2.0, &screen(480.0, 1080.0));
        assert_eq!(narrow.width, 480.0 - 2.0 * SCREEN_GAP);
        assert!(narrow.stacked && narrow.scrolls && narrow.chars < LINE_CHARS);
        // The body gives way, never the buttons.
        let low = Fit::new(LINES_MAX, 2.0, &screen(1920.0, 340.0));
        assert_eq!(low.height, 340.0 - 2.0 * SCREEN_GAP);
        assert!(low.scrolls && !low.stacked);
    }

    #[test]
    fn an_open_card_keeps_its_size() {
        let fit = Fit::new(1, 1.5, &screen(1920.0, 1080.0));
        let card = LogOut { open: true, fit: Some(fit), ..LogOut::default() };
        assert_eq!(card.fit_on(&screen(800.0, 600.0)), fit);
        let card = LogOut { open: false, ..card };
        assert_eq!(card.fit_on(&screen(1920.0, 1080.0)).scale, text::scale().max(1.0));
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

        let sheets = unsaved("Sheets", "“budget.ods” and 2 more couldn’t be saved.");
        let two = "These couldn’t be saved:\nText Editor: “notes.txt”\nSheets: “budget.ods” and 2 more";
        assert_eq!(lost(&[notes.clone(), sheets], lines_for(2), LINE_CHARS), two);
        let many = vec![notes; 6];
        let line = "Text Editor: “notes.txt”";
        for (n, end) in [(2, line), (3, line), (4, line), (5, "and 2 more apps"), (6, "and 3 more apps")] {
            let said = lost(&many[..n], lines_for(n), LINE_CHARS);
            assert!(said.ends_with(end), "{said}");
            assert_eq!(said.lines().count(), lines_for(n), "{said}");
        }
        // Opened before it was read: there is room for one, or for two and no more.
        let said = |n: usize| lost(&many[..n], LINES, LINE_CHARS);
        assert_eq!(said(3), format!("These couldn’t be saved:\n{line}\nand 2 more apps"));
        assert_eq!(said(2), format!("These couldn’t be saved:\n{line}\n{line}"));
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
                let mut lines = said.lines().map(|l| l.chars().count());
                assert!(lines.next().unwrap_or(0) <= chars && lines.all(|l| l <= LINE_CHARS), "{said}");
                let said = of_several(&unsaved(app, &what), chars);
                assert!(said.lines().count() == 1 && said.chars().count() <= chars, "{said}");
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
        assert_eq!(card.again.len(), 2);
        card.looked(vec![], at(600));
        assert_eq!(card.again.len(), 2, "a lock let go to take another");
        card.looked(vec![], at(1600));
        assert!(card.again.is_empty());
        // Two of the same text are two.
        assert_eq!(news(&[notes(), notes()].concat(), &notes()), ["Text Editor"]);

        // Canceled before logind answered.
        let mut card = LogOut::default();
        assert!(card.confirmed(at(0)));
        card.on_close();
        assert!(!card.may_act(vec![], at(1)));
    }

    #[test]
    fn what_the_card_did_not_have_is_always_asked_for() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let clock = |n: u64| unsaved("Clock", &n.to_string());
        let press = |card: &mut LogOut, s: u64, read: Vec<Unsaved>| {
            card.pressed = Some((at(s), card.unsaved.clone()));
            assert!(card.confirmed(at(s)));
            card.may_act(read, at(s))
        };
        let twice = || {
            let mut card = LogOut::default();
            assert!(!press(&mut card, 1, vec![clock(1)]));
            assert!(!press(&mut card, 2, vec![clock(2)]));
            card
        };
        // The third time obeys for the clock, not for another program or a second one of it.
        assert!(press(&mut twice(), 3, vec![clock(3)]));
        let editor = unsaved("Text Editor", "“notes.txt” couldn’t be saved.");
        assert!(!press(&mut twice(), 3, vec![clock(3), editor.clone()]));
        assert!(!press(&mut twice(), 3, vec![clock(3), clock(4)]));

        // Everything saved, says the card, and then something is not.
        let mut card = twice();
        card.looked(vec![], at(3));
        assert!(!press(&mut card, 3, vec![clock(3)]));

        // It said the same for a while: another thing is worth two questions again.
        let mut card = twice();
        card.looked(vec![clock(2)], at(3));
        assert!(!press(&mut card, 4, vec![clock(3)]));

        // One that falls and comes back: shown as the button goes down, it is no news.
        let mut card = LogOut::default();
        assert!(!press(&mut card, 1, vec![clock(0)]));
        card.looked(vec![], at(2));
        card.looked(vec![clock(0)], at(3));
        assert!(press(&mut card, 4, vec![clock(0)]));

        // The one it asks for is named, not one of «and 2 more apps», and stays so.
        let mut card = LogOut { lines: LINES, ..LogOut::default() };
        let all = |n| vec![unsaved("A", "a"), unsaved("B", "b"), clock(n)];
        card.show(all(0), at(0));
        assert!(!press(&mut card, 1, all(1)));
        let first = |card: &LogOut| card.body(LINE_CHARS).lines().nth(1).map(str::to_string);
        assert_eq!(first(&card).as_deref(), Some("Clock: 1"));
        card.looked(all(1), at(2));
        assert_eq!(first(&card).as_deref(), Some("Clock: 1"));
    }

    #[test]
    fn an_open_card_that_is_asked_for_again_starts_over() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let notes = vec![unsaved("Text Editor", "“notes.txt” couldn’t be saved.")];
        let mut card = LogOut::default();
        assert!(card.first(Way::Restart, notes, at(0)));
        assert!(card.ready);
        card.open = true;
        card.ready = false;
        // The button does another thing now.
        assert!(!card.first(Way::LogOut, vec![], at(1000)));
        assert!((card.way, card.open, card.ready) == (Way::LogOut, true, false));
        assert!(!card.confirmed(at(1400)));
        assert!(card.confirmed(at(1500)));
    }

    #[test]
    fn it_always_asks_and_not_the_click_that_chose_it() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for (way, title) in [(Way::LogOut, "Log Out?"), (Way::Restart, "Restart?"), (Way::ShutDown, "Shut Down?")] {
            let mut card = LogOut::default();
            assert!(card.first(way, vec![], at(0)), "{title}");
            assert_eq!((card.title().as_str(), card.body(LINE_CHARS).as_str()), (title, BODY));
            card.pressed = Some((at(499), vec![]));
            assert!(!card.confirmed(at(550)), "{title}: the second half of a double click");
            card.pressed = Some((at(500), vec![]));
            assert!(card.confirmed(at(550)), "{title}");
        }
    }

    #[test]
    fn sleeping_is_not_asked() {
        let asked = [PowerAction::Suspend, PowerAction::Hibernate, PowerAction::Reboot, PowerAction::PowerOff].map(Way::of);
        assert_eq!(asked, [None, None, Some(Way::Restart), Some(Way::ShutDown)]);
    }

    #[test]
    fn a_click_that_went_down_before_the_question_is_no_answer() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let notes = || vec![unsaved("Text Editor", "“notes.txt” couldn’t be saved.")];
        let mut card = LogOut { pressed: Some((at(0), vec![])), ..LogOut::default() };
        card.show(notes(), at(10));
        assert!(card.confirmed(at(20)));
        // The second click goes down with it on the screen, before the first has its answer.
        card.pressed = Some((at(40), card.unsaved.clone()));
        assert!(!card.may_act(notes(), at(60)));
        assert!(!card.confirmed(at(2000)));
        // Shown a while before the question: the half second is the question's.
        card.pressed = Some((at(559), card.unsaved.clone()));
        assert!(!card.confirmed(at(570)));
        card.pressed = Some((at(560), card.unsaved.clone()));
        assert!(card.confirmed(at(570)));
        assert!(card.may_act(notes(), at(571)));
    }

    #[test]
    fn it_says_so_once_everything_is_saved() {
        let mut card = LogOut { way: Way::Restart, was_unsaved: true, ..LogOut::default() };
        assert_eq!((card.title().as_str(), card.body(LINE_CHARS).as_str()), ("Restart?", "Everything is saved now."));
        card.unsaved = vec![unsaved("Text Editor", "“notes.txt” couldn’t be saved.")];
        assert_eq!(card.title(), "Restart Without Saving?");
        let card = LogOut { was_unsaved: true, ..LogOut::default() };
        assert_eq!((card.title().as_str(), card.body(LINE_CHARS).as_str()), ("Log Out?", BODY));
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
