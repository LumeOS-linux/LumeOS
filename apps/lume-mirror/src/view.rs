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

/// The border around the screen, and the corners outside of it.
pub const BORDER: f32 = 5.0;
pub const RADIUS: f32 = 46.0;
const BORDER_COLOR: Color = Color::from_rgb(0.031, 0.035, 0.043);

/// The capsules: how high, and how far over the phone.
pub const BAR_H: f32 = 36.0;
pub const BAR_GAP: f32 = 10.0;
/// The narrowest phone they fit over.
pub const BAR_MIN_W: f32 = 240.0;

/// A turn of the arc while it connects.
const TURN: Duration = Duration::from_millis(1000);

const ICON: f32 = 92.0;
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

/// What stands in for the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Off(Why),
    Connecting,
    Locked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Away,
    Shizuku,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Connect,
    Disconnect,
    Settings,
}

impl Notice {
    fn words(self, phone: &str) -> (&'static str, String) {
        let phone = keep(phone);
        match self {
            Notice::Off(why) => (
                "Phone Disconnected",
                match why {
                    Why::Away | Why::Stopped => format!("Keep your {phone} on and connected to Lume."),
                    Why::Shizuku => format!("Open Shizuku on your {phone} and start it."),
                    Why::Failed => format!("Your {phone} answered, but its screen did not come."),
                },
            ),
            Notice::Connecting => ("Connecting…", phone),
            Notice::Locked => ("Phone Locked", format!("Unlock your {phone} to see its screen here.")),
        }
    }

    fn buttons(self) -> &'static [(&'static str, bool, Press)] {
        match self {
            Notice::Off(_) => &[("Device Settings", false, Press::Settings), ("Connect", true, Press::Connect)],
            Notice::Connecting => &[("Cancel", false, Press::Disconnect)],
            Notice::Locked => &[("Disconnect", false, Press::Disconnect)],
        }
    }
}

/// A name is not broken over two lines.
fn keep(name: &str) -> String {
    name.replace(' ', "\u{a0}")
}

fn faded(c: Color, alpha: f32) -> Color {
    Color { a: c.a * alpha, ..c }
}

fn svg<'a, M: 'a>(bytes: &'static [u8], size: f32, color: Color, turned: f32) -> Element<'a, M> {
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

/// `notice`, `alpha` opaque. `time` turns the arc.
pub fn notice<'a, M: Clone + 'a>(
    notice: Notice,
    phone: &str,
    look: &Palette,
    alpha: f32,
    time: Duration,
    on: impl Fn(Press) -> M,
) -> Element<'a, M> {
    let glass = glass_of(look);
    let ink = |a: f32| faded(glass.fg, a * alpha);
    let icon: Element<'a, M> = match notice {
        Notice::Off(_) => svg(icon!("phone-off"), ICON, ink(0.64), 0.0),
        Notice::Locked => svg(icon!("lock"), ICON, ink(0.64), 0.0),
        Notice::Connecting => {
            let turn = time.as_secs_f32() / TURN.as_secs_f32() % 1.0 * std::f32::consts::TAU;
            cosmic::iced::widget::stack![
                svg(icon!("ring"), ICON, ink(0.20), 0.0),
                svg(icon!("phone"), ICON, ink(0.64), 0.0),
                svg(icon!("arc"), ICON, ink(0.64), turn),
            ]
            .into()
        }
    };
    let (title, text) = notice.words(phone);
    let buttons = notice.buttons().iter().map(|&(label, main, press)| {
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
    .height(BLOCK_H)
    .apply(container)
    .padding([0.0, 16.0])
    .center(Length::Fill)
    .into()
}

/// The glass the notices are on, `opacity` opaque: the compositor blurs what
/// is behind, this only tints it.
pub fn plate<'a, M: 'a>(look: &Palette, opacity: f32) -> Element<'a, M> {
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

fn fill<'a, M: 'a>(color: Option<Color>, border: Border) -> Element<'a, M> {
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
    /// The capsule itself, where there is no button.
    Grab,
    /// The pointer is over the lights, or not.
    Lights(bool),
    /// Over this one of the others.
    Over(Option<u8>),
}

/// The capsules. `live`: the phone's screen shows, and has something to do
/// with its keys.
pub fn bar<'a, M: Clone + 'a>(
    look: &Palette,
    lights: lights::State,
    over: Option<u8>,
    live: bool,
    on: impl Fn(Tool) -> M + Copy + 'a,
) -> Element<'a, M> {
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
        let keys = widget::row::with_children(vec![
            key(0, icon!("back"), Tool::Back),
            key(1, icon!("home"), Tool::Home),
            key(2, icon!("recents"), Tool::Recents),
            container(line).padding([0.0, 4.0]).into(),
            key(3, icon!("rotate"), Tool::Rotate),
        ])
        .align_y(Alignment::Center);
        row.push(capsule(container(keys).padding([0.0, 4.0]).into()));
    }
    widget::row::with_children(row).height(BAR_H).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_notice_says_what_to_do_and_names_the_phone() {
        let all = [Why::Away, Why::Shizuku, Why::Failed, Why::Stopped].map(Notice::Off);
        for notice in all.into_iter().chain([Notice::Connecting, Notice::Locked]) {
            let (title, text) = notice.words("Galaxy S22 Ultra");
            assert!(!title.is_empty() && text.contains("Galaxy\u{a0}S22\u{a0}Ultra"), "{notice:?}: {text}");
            assert!(!notice.buttons().is_empty());
        }
    }
}
