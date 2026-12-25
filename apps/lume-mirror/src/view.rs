//! What is drawn: the glass that stands in for the phone while its screen
//! does not show, the border around the screen, and the two capsules that
//! come over the phone with the pointer.

use std::rc::Rc;
use std::time::Duration;

use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Radians, mouse};
use cosmic::widget::{self, container, mouse_area};
use cosmic::{Apply, Element};
use lume_ui::lights::{self, Light};
use lume_ui::palette::{Palette, PopupGlass};
use lume_ui::relief::{Lens, Relief, relief};
use lume_ui::sidebar;

use crate::nevoa;
use crate::phone::There;

/// The border around the screen, and the corners outside of it.
pub const BORDER: f32 = 5.0;
pub const RADIUS: f32 = 46.0;
const BORDER_COLOR: Color = Color::from_rgb(0.031, 0.035, 0.043);

/// The capsules: how high, and how far over the phone.
pub const BAR_H: f32 = 36.0;
pub const BAR_GAP: f32 = 10.0;
/// The narrowest phone they fit over.
pub const BAR_MIN_W: f32 = 268.0;

/// A turn of the arc while it connects.
const TURN: Duration = Duration::from_millis(1000);

pub const ICON: f32 = 92.0;
const BUTTON_H: f32 = 44.0;
/// Icon, title, text and two buttons: always as much, so that nothing moves
/// from one state to the next.
const BLOCK_H: f32 = 312.0;
const BLOCK_W: f32 = 284.0;

macro_rules! icon {
    ($name:literal) => {
        include_bytes!(concat!("../assets/icons/", $name, ".svg"))
    };
}
pub(crate) use icon;

/// What stands in for the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Off(Why),
    /// Some are there, and which it is has to be said.
    Choose,
    Connecting,
    Locked,
    /// The app on the phone lets nobody see it elsewhere.
    Guarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Away,
    Shizuku,
    NoKey,
    Unproven,
    Failed,
    Stopped,
    /// By who has the phone in hand, there.
    TurnedOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Connect,
    Disconnect,
    Settings,
    /// Another one than the one that was picked.
    Other,
    /// The one with this number.
    Pick(usize),
    /// With what was typed.
    Unlock,
    /// Away from the app that is not to be seen.
    Home,
}

/// How far the phone is from being unlocked from here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Unlock {
    /// It waits for what is typed.
    #[default]
    Asks,
    /// The phone is at it.
    Tries,
    /// That was not it.
    Wrong,
    /// The phone did not take any.
    NotAsked,
    /// The phone did not answer.
    Away,
}

/// The phone's lock, as it is here.
#[derive(Clone, Copy, Default)]
pub struct Lock<'a> {
    pub typed: &'a str,
    pub unlock: Unlock,
    /// The window the phone had in front, where it did not take any.
    pub front: &'a str,
}

impl Lock<'_> {
    pub fn can_unlock(&self) -> bool {
        !self.typed.is_empty() && self.unlock != Unlock::Tries
    }
}

/// The phone, as far as it is known.
#[derive(Clone, Copy)]
pub struct Who<'a> {
    pub name: &'a str,
    /// It was picked before.
    pub is_kept: bool,
    /// Those there are to choose from.
    pub others: &'a [There],
    pub lock: Lock<'a>,
}

impl Notice {
    pub fn words(self, who: Who) -> (&'static str, String) {
        let phone = keep(who.name);
        match self {
            Notice::Off(why) => (
                "Phone Disconnected",
                match why {
                    Why::Away | Why::Stopped => format!("Connect the {phone} by cable."),
                    Why::TurnedOff => format!("Turned off on your {phone}."),
                    Why::Shizuku => format!("Open Shizuku on your {phone} and start it."),
                    Why::NoKey => format!("Connect the {phone} by cable once to secure it."),
                    Why::Unproven => format!("Could not confirm this is your {phone}. Connect it by cable."),
                    Why::Failed => format!("Your {phone} answered, but its screen did not come."),
                },
            ),
            Notice::Choose if who.others.len() == 1 => {
                ("Choose Your Phone", format!("Is this your {phone}?\nIt will be remembered."))
            }
            Notice::Choose => ("Choose Your Phone", format!("Which one is your {phone}?\nIt will be remembered.")),
            Notice::Connecting => ("Connecting…", phone),
            Notice::Guarded => {
                ("Screen Protected", format!("This app doesn't allow its screen here. Use it on your {phone}."))
            }
            Notice::Locked if !nevoa::on() => ("Phone Locked", format!("Unlock your {phone} to see its screen here.")),
            Notice::Locked => (
                "Phone Locked",
                match who.lock.unlock {
                    Unlock::Asks => format!("Type the PIN or password of your {phone}, or unlock it there."),
                    Unlock::Tries => format!("Unlocking your {phone}…"),
                    Unlock::Wrong => "Not unlocked. Check the PIN or password. After many tries, wait.".into(),
                    // To be read out to who can do something about it.
                    Unlock::NotAsked if !who.lock.front.is_empty() => {
                        format!("Not typed. On the phone's screen: {}", window(who.lock.front))
                    }
                    Unlock::NotAsked => format!("Your {phone} did not take it. Unlock it there."),
                    Unlock::Away => format!("Your {phone} did not answer. Unlock it there."),
                },
            ),
        }
    }

    pub fn buttons(self, who: Who) -> Vec<(String, bool, Press)> {
        let button = |label: &str, main, press| (label.to_string(), main, press);
        match self {
            Notice::Off(why) => {
                let other = if who.is_kept { ("Use Another Phone", Press::Other) } else { ("Device Settings", Press::Settings) };
                let again = if why == Why::TurnedOff { "Reconnect" } else { "Connect" };
                vec![button(other.0, false, other.1), button(again, true, Press::Connect)]
            }
            Notice::Choose => {
                let others = who.others.iter().enumerate();
                let mut all: Vec<_> = others.map(|(i, other)| (named(other, who.others), false, Press::Pick(i))).collect();
                all.push(button("Try Again", false, Press::Connect));
                all
            }
            Notice::Connecting => vec![button("Cancel", false, Press::Disconnect)],
            Notice::Guarded => {
                vec![button("Go to Home Screen", true, Press::Home), button("Disconnect", false, Press::Disconnect)]
            }
            Notice::Locked if !nevoa::on() => vec![button("Disconnect", false, Press::Disconnect)],
            Notice::Locked => vec![button("Unlock", true, Press::Unlock), button("Disconnect", false, Press::Disconnect)],
        }
    }
}

/// The end of a window's name, which says which it is: an app's begins with
/// the app's.
fn window(name: &str) -> String {
    let last = name.rsplit(['/', '.']).next().unwrap_or(name);
    short(last, 26)
}

/// Its name and its model; of two that have the same, how its serial ends,
/// which is on the box and in its settings.
fn named(phone: &There, all: &[There]) -> String {
    let (name, model) = (phone.name.as_str(), phone.model.as_str());
    if all.iter().filter(|other| other.name == name && other.model == model).count() > 1 {
        let end: String = phone.id.chars().skip(phone.id.chars().count().saturating_sub(4)).collect();
        return format!("{} · …{end}", short(name, 20));
    }
    if name == model { short(name, 28) } else { format!("{} · {}", short(name, 18), short(model, 12)) }
}

pub fn short(s: &str, most: usize) -> String {
    if s.chars().count() <= most { s.to_string() } else { s.chars().take(most - 1).chain(['…']).collect() }
}

/// A name is not broken over two lines.
fn keep(name: &str) -> String {
    name.replace(' ', "\u{a0}")
}

pub fn faded(c: Color, alpha: f32) -> Color {
    Color { a: c.a * alpha, ..c }
}

pub fn svg<'a, M: 'a>(bytes: &'static [u8], size: f32, color: Color, turned: f32) -> Element<'a, M> {
    widget::svg(widget::svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .rotation(Radians(turned))
        // The color's own alpha is not heeded.
        .opacity(color.a)
        .class(cosmic::theme::Svg::Custom(Rc::new(move |_| cosmic::iced::widget::svg::Style { color: Some(Color { a: 1.0, ..color }) })))
        .into()
}

fn words<'a, M: 'a>(text: impl Into<std::borrow::Cow<'a, str>> + 'a, size: f32, weight: Weight, color: Color) -> Element<'a, M> {
    let size = lume_ui::text::px(size);
    widget::text(text)
        .size(size)
        .line_height(cosmic::iced::widget::text::LineHeight::Relative(1.35))
        .font(cosmic::iced::Font { weight, ..cosmic::font::default() })
        .align_x(Alignment::Center)
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(color))
        .into()
}

fn dimmed(r: Relief, alpha: f32) -> Relief {
    let mut r = r;
    r.fill = r.fill.map(|c| faded(c, alpha));
    r.ring = faded(r.ring, alpha);
    r.top = faded(r.top, alpha);
    r.bottom = faded(r.bottom, alpha);
    r.wire = faded(r.wire, alpha);
    for s in &mut r.shadows {
        s.color = faded(s.color, alpha);
    }
    // The edge is pictures of its own: it comes and goes with the rest.
    if alpha < 0.5 {
        r.lens = None;
    }
    r
}

fn glass_of(look: &Palette) -> PopupGlass {
    PopupGlass::new(look.popup_opacity.unwrap_or(1.0), look.popup_tone())
}

/// How far round the arc is after `time`.
pub fn turned(time: Duration) -> f32 {
    time.as_secs_f32() / TURN.as_secs_f32() % 1.0 * std::f32::consts::TAU
}

/// `notice`, `alpha` opaque. `time` turns the arc.
pub fn notice<'a, M: Clone + 'static>(
    notice: Notice,
    who: Who<'a>,
    look: &Palette,
    alpha: f32,
    time: Duration,
    on: impl Fn(Press) -> M + Copy + 'static,
    typed: impl Fn(String) -> M + 'static,
) -> Element<'a, M> {
    if nevoa::on() {
        return nevoa::notice(notice, who, look, alpha, time, on, typed);
    }
    let glass = glass_of(look);
    let ink = |a: f32| faded(glass.fg, a * alpha);
    let icon: Element<'a, M> = match notice {
        Notice::Off(_) => svg(icon!("phone-off"), ICON, ink(0.64), 0.0),
        // The phone is drawn to stand in the ring.
        Notice::Choose => cosmic::iced::widget::stack![
            svg(icon!("ring"), ICON, ink(0.20), 0.0),
            svg(icon!("phone"), ICON, ink(0.64), 0.0),
        ]
        .into(),
        Notice::Locked => svg(icon!("lock"), ICON, ink(0.64), 0.0),
        Notice::Guarded => svg(icon!("shield"), ICON, ink(0.64), 0.0),
        Notice::Connecting => cosmic::iced::widget::stack![
            svg(icon!("ring"), ICON, ink(0.20), 0.0),
            svg(icon!("phone"), ICON, ink(0.64), 0.0),
            svg(icon!("arc"), ICON, ink(0.64), turned(time)),
        ]
        .into(),
    };
    let (title, text) = notice.words(who);
    let buttons = notice.buttons(who);
    // With more than two, it grows.
    let block = BLOCK_H + (BUTTON_H + 10.0) * buttons.len().saturating_sub(2) as f32;
    let buttons = buttons.into_iter().map(|(label, main, press)| {
        let (plate, color) = if main {
            let fill = [look.accent; 3];
            (Relief { fill, ..glass.bubble }, look.fg_on_accent)
        } else {
            (glass.bubble, glass.fg)
        };
        let label = words(label, 15.0, Weight::Medium, faded(color, alpha));
        let plate = relief(container(label).center_y(BUTTON_H), dimmed(plate, alpha), BUTTON_H / 2.0);
        Element::from(mouse_area(plate).on_press(on(press)).interaction(mouse::Interaction::Pointer))
    });
    widget::column::with_children(vec![
        container(icon).center_x(Length::Fill).into(),
        widget::Space::new().height(24).into(),
        words(title, 20.0, Weight::Semibold, ink(1.0)),
        widget::Space::new().height(6).into(),
        container(words(text, 14.0, Weight::Normal, faded(glass.fg_subtle, alpha))).height(40).into(),
        widget::Space::new().height(24).into(),
        widget::column::with_children(buttons).spacing(10).into(),
    ])
    .width(BLOCK_W)
    .height(block)
    .apply(container)
    .padding([0.0, 16.0])
    .center(Length::Fill)
    .into()
}

/// The glass the notices are on, `share` of itself: the compositor blurs what
/// is behind, this only tints it.
pub fn plate<'a, M: 'a>(look: &Palette, focused: bool, share: f32) -> Element<'a, M> {
    if nevoa::on() {
        return nevoa::plate(look, share);
    }
    let opacity = sidebar::alpha(focused) * share;
    let color = faded(Color { a: 1.0, ..glass_of(look).card }, opacity);
    let edge = if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.16) } else { Color::from_rgba(1.0, 1.0, 1.0, 0.55) };
    fill(Some(color), Border { radius: RADIUS.into(), width: 0.625, color: faded(edge, opacity.min(1.0)) })
}

/// The phone's border, and nothing inside. It goes on past the window, which
/// the compositor cuts round: no pixel is left between the two.
pub fn border<'a, M: 'a>() -> Element<'a, M> {
    const PAST: f32 = 2.0;
    let ring = Border { radius: (RADIUS + PAST).into(), width: BORDER + PAST, color: BORDER_COLOR };
    container(fill(None, ring)).padding(-PAST).into()
}

pub fn fill<'a, M: 'a>(color: Option<Color>, border: Border) -> Element<'a, M> {
    container(widget::Space::new().width(Length::Fill).height(Length::Fill))
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: color.map(Background::Color),
            border,
            ..Default::default()
        })))
        .into()
}

/// What the capsules do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Close,
    Minimize,
    Back,
    Home,
    Recents,
    Rotate,
    /// The phone's own screen, dark or lit.
    Panel,
    /// The capsule itself, where there is no button.
    Grab,
    /// The pointer is over the lights, or not.
    Lights(bool),
    /// Over this one of the others.
    Over(Option<u8>),
}

/// What the button for the phone's own screen shows, and does.
pub fn panel(dark: bool) -> (&'static [u8], &'static str) {
    if dark { (icon!("screen-off"), "Turn On Phone Screen") } else { (icon!("screen"), "Turn Off Phone Screen") }
}

/// The capsules. `live`: the phone's screen shows, and has something to do
/// with its keys. `dark`: its own panel is to be off; `None` has no button for it.
pub fn bar<'a, M: Clone + 'static>(
    look: &Palette,
    lights: lights::State,
    over: Option<u8>,
    live: bool,
    dark: Option<bool>,
    on: impl Fn(Tool) -> M + Copy + 'a,
) -> Element<'a, M> {
    if nevoa::on() {
        return nevoa::bar(look, live, dark, on);
    }
    let glass = glass_of(look);
    let capsule = |content: Element<'a, M>| -> Element<'a, M> {
        let card = Relief {
            fill: [glass.card; 3],
            mid: 0.5,
            ring: Color::TRANSPARENT,
            top: Color::TRANSPARENT,
            bottom: Color::TRANSPARENT,
            wire: Color::TRANSPARENT,
            shadows: [glass.contact[0], glass.contact[1]],
            lens: Some(Lens::raised(glass.tone)),
        };
        mouse_area(relief(container(content).center_y(BAR_H), card, BAR_H / 2.0)).on_press(on(Tool::Grab)).into()
    };
    let window = lights::only(&[Light::Close, Light::Minimize], lights, look.dark, move |e| match e {
        lights::Event::Press(Light::Close) => on(Tool::Close),
        lights::Event::Press(_) => on(Tool::Minimize),
        lights::Event::Hover(hovered) => on(Tool::Lights(hovered)),
        lights::Event::Focus(_) => on(Tool::Over(None)),
    });
    let mut row = vec![
        capsule(container(window).padding([0.0, 13.0]).into()),
        widget::Space::new().width(Length::Fill).into(),
    ];
    if live {
        let key = |i: u8, bytes: &'static [u8], tool: Tool| -> Element<'a, M> {
            let plate = if over == Some(i) { glass.hover } else { Color::TRANSPARENT };
            mouse_area(
                container(svg(bytes, 17.0, glass.fg, 0.0)).center_x(34).center_y(28).class(
                    cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(plate)),
                        border: Border { radius: 14.0.into(), ..Default::default() },
                        ..Default::default()
                    })),
                ),
            )
            .on_press(on(tool))
            .on_enter(on(Tool::Over(Some(i))))
            .on_exit(on(Tool::Over(None)))
            .into()
        };
        let line = container(widget::Space::new().width(1).height(16)).class(cosmic::style::Container::Custom(
            Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(glass.divider)),
                ..Default::default()
            }),
        ));
        let mut keys = vec![
            key(0, icon!("back"), Tool::Back),
            key(1, icon!("home"), Tool::Home),
            key(2, icon!("recents"), Tool::Recents),
            container(line).padding([0.0, 4.0]).into(),
            key(3, icon!("rotate"), Tool::Rotate),
        ];
        keys.extend(dark.map(|dark| key(4, panel(dark).0, Tool::Panel)));
        let keys = widget::row::with_children(keys).align_y(Alignment::Center);
        row.push(capsule(container(keys).padding([0.0, 4.0]).into()));
    }
    widget::row::with_children(row).height(BAR_H).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_notice_says_what_to_do_and_names_the_phone() {
        let all = [Why::Away, Why::Shizuku, Why::NoKey, Why::Unproven, Why::Failed, Why::Stopped, Why::TurnedOff].map(Notice::Off);
        let who = Who { name: "Galaxy S22 Ultra", is_kept: false, others: &[], lock: Lock::default() };
        for notice in all.into_iter().chain([Notice::Choose, Notice::Connecting, Notice::Locked, Notice::Guarded]) {
            let (title, text) = notice.words(who);
            assert!(!title.is_empty() && text.contains("Galaxy\u{a0}S22\u{a0}Ultra"), "{notice:?}: {text}");
            assert!(!notice.buttons(who).is_empty());
        }
    }

    #[test]
    fn each_phone_there_is_has_a_button_with_its_name_and_model() {
        let others = [
            There::new("Galaxy S22 Ultra", "SM-S908E", "R5CT10ABCDE"),
            There::new("sdk_gphone64_x86_64", "sdk_gphone64_x86_64", "EMU"),
            There::new("The phone of somebody else", "SM-S908E", "Z3"),
        ];
        let who = Who { name: "phone", is_kept: false, others: &others, lock: Lock::default() };
        let all = Notice::Choose.buttons(who);
        let labels: Vec<_> = all.iter().map(|(label, ..)| label.as_str()).collect();
        assert_eq!(labels, ["Galaxy S22 Ultra · SM-S908E", "sdk_gphone64_x86_64", "The phone of some… · SM-S908E", "Try Again"]);
        assert_eq!((all[1].2, all[3].2), (Press::Pick(1), Press::Connect));
        let twins = ["R5CT10ABCDE", "Z3"].map(|id| There::new("Galaxy S22 Ultra", "SM-S908E", id));
        let labels = Notice::Choose.buttons(Who { others: &twins, ..who }).into_iter().map(|b| b.0).collect::<Vec<_>>();
        assert_eq!(labels[..2], ["Galaxy S22 Ultra · …BCDE", "Galaxy S22 Ultra · …Z3"]);
        // Who has picked one can pick another.
        assert_eq!(Notice::Off(Why::Away).buttons(Who { is_kept: true, ..who })[0].2, Press::Other);
    }
}
