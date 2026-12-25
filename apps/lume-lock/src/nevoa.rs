// SPDX-License-Identifier: GPL-3.0-only
//! The lock screen in the visual `nevoa`, and the login, which has the same: a
//! clock on the wallpaper, a sheet with who it is and their password, and a
//! strip with the state of the computer. Only how it is drawn: what it holds
//! and does is `main.rs`'s, the same in both visuals.
//!
//! Nothing here is glass. A lock surface has only the client's own wallpaper
//! behind it, so the sheets are solid.

use std::borrow::Cow;
use std::sync::LazyLock;

use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{column, row, stack};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Length, Padding, Pixels};
use cosmic::widget::{self, container, icon, image, svg};
use cosmic::{Element, theme};
use lume_ui::palette::Palette;
use lume_ui::shell::avatar;
use lume_ui::shell::button::{Kind, Size, icon_button};
use lume_ui::shell::field::{WellState, well};
use lume_ui::shell::sheet::sheet;
use lume_ui::shell::wall;
use lume_ui::text::{self as letter, Style, Text};
use lume_ui::tokens;

use crate::power::SystemStatus;
use crate::style::{ARROW_RIGHT, ICON_BATTERY, ICON_CAPS, ICON_ETHERNET, ICON_LOCK, ICON_WIFI};

/// The width of the password's box, and of what is said under it.
const BOX: f32 = 272.0;
/// Two lines, so that the sheet keeps its height with a longer message.
const SAID: f32 = 30.0;
/// Over the hint of a screen that has no field.
const HINT: f32 = 74.0;

static ICON_GO: LazyLock<icon::Handle> = LazyLock::new(|| icon::from_svg_bytes(ARROW_RIGHT).symbolic(true));

/// Whether this visual is the one built in. Asked once for the whole program.
pub fn on() -> bool {
    tokens::now().nevoa()
}

/// Before [`read_look`] says otherwise.
pub fn first_look() -> Palette {
    // So that `strings` on the program says which tokens it was built with.
    std::hint::black_box(lume_tokens::values::STAMP);
    Palette::new(true, lume_ui::theme::accent(None, true), 1.0)
}

/// The theme and the accent of whoever this is, `None` when they cannot be
/// read.
///
/// On a thread that nobody waits for: a file that never ends may hold it, and
/// must hold up neither the lock nor the answer to a password. So not
/// `lume_ui::theme::subscription` either, which reads on the program's own
/// threads and asks the compositor for the popups' glass, of which there is
/// none here.
pub async fn read_look() -> Option<Palette> {
    let (tell, told) = tokio::sync::oneshot::channel();
    let read = move || {
        let settings = lume_ui::theme::settings();
        let dark = lume_ui::theme::is_dark();
        let accent = lume_ui::theme::accent(settings.as_ref().and_then(|v| v.get("accent")?.as_str()), dark);
        let _ = tell.send(Palette::new(dark, accent, 1.0));
    };
    std::thread::Builder::new().name("look".into()).spawn(read).ok()?;
    told.await.ok()
}

/// How light the wallpaper is where the clock is written, from 0 to 1.
pub fn light_behind_clock(width: u32, height: u32, rgba: &[u8]) -> f32 {
    let linear = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let (w, h) = (width as usize, height as usize);
    if rgba.len() < w * h * 4 {
        return 0.0;
    }
    let (mut sum, mut seen) = (0.0, 0u32);
    for y in (h * 15 / 100..h * 40 / 100).step_by((h / 64).max(1)) {
        for x in (w * 35 / 100..w * 65 / 100).step_by((w / 64).max(1)) {
            let at = (y * w + x) * 4;
            sum += 0.2126 * linear(rgba[at]) + 0.7152 * linear(rgba[at + 1]) + 0.0722 * linear(rgba[at + 2]);
            seen += 1;
        }
    }
    if seen == 0 { 0.0 } else { sum / seen as f32 }
}

/// How strong the veil is follows the wallpaper, never the theme; what is
/// written on it is light either way. The backdrop without a wallpaper is dark.
pub fn wall_is_dark(light: Option<f32>) -> bool {
    light.is_none_or(|l| l <= tokens::now().bar.wall_dark_to)
}

/// All that a screen shows but the field.
#[derive(Clone, Copy)]
pub struct Screen<'a> {
    pub look: Palette,
    pub wallpaper: Option<&'a image::Handle>,
    pub wall_dark: bool,
    pub date: &'a str,
    pub time: &'a str,
    pub status: &'a SystemStatus,
    /// The desktop that a login opens; none where the session is locked.
    pub desktop: Option<&'a str>,
    pub name: &'a str,
    pub initials: &'a str,
    pub picture: Option<&'a image::Handle>,
    pub said: Said<'a>,
}

/// The line under the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said<'a> {
    Wrong(&'a str),
    Busy,
    CapsLock,
    /// Something that is being done, or was. A login's.
    #[allow(dead_code)]
    Note(&'a str),
    /// Something that did not happen, but not the password's. A login's.
    #[allow(dead_code)]
    Warn(&'a str),
    Hint(&'a str),
}

/// What only a login has: who else there is and the desktop, in the sheet, and
/// what is under it.
pub struct Around<'a, M> {
    pub people: Option<Element<'a, M>>,
    pub desktop: Option<Element<'a, M>>,
    pub foot: Element<'a, M>,
}

/// The screen with the field, whose `input` is the program's: how a password
/// is read and kept is not this module's. Without the wallpaper, which the
/// login has on a surface of its own.
pub fn screen<'a, M: Clone + 'static>(s: Screen<'a>, field: Field<'a, M>, around: Around<'a, M>) -> Element<'a, M> {
    let Around { people, desktop, foot } = around;
    let bottom = if desktop.is_some() { 14.0 } else { 10.0 };
    let sheet = sheet(s.look, move |p| {
        widget::column::with_capacity(6)
            .push(face(s.picture, s.initials, p))
            .push(name(s.name, p))
            .push_maybe(people)
            .push(password(field, s.said, p))
            .push(said(s.said, p))
            .push_maybe(desktop)
            .spacing(10)
            .align_x(Alignment::Center)
    })
    .padding(Padding { top: 20.0, right: 24.0, bottom, left: 24.0 });
    column![
        strip(&s),
        widget::Space::new().height(Length::FillPortion(2)),
        clock(&s),
        widget::Space::new().height(Length::FillPortion(5)),
        sheet.view(),
        foot,
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Horizontal::Center)
    .into()
}

/// The other screens: the wallpaper and the clock. A click brings the field.
pub fn other_screen<'a, M: 'static>(s: Screen<'a>) -> Element<'a, M> {
    let clock = container(clock(&s)).center(Length::Fill);
    let hint = line("Click to unlock on this display", Style::Callout, false, ink(&s));
    let hint = container(hint)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Bottom)
        .padding(Padding { bottom: HINT, ..Padding::ZERO });
    stack![backdrop(s, false), clock, hint].width(Length::Fill).height(Length::Fill).into()
}

fn ink(s: &Screen<'_>) -> Color {
    wall::ink(s.wall_dark, &s.look)
}

/// On one line, however long.
fn name<'a, M: 'a>(name: &'a str, p: Palette) -> Element<'a, M> {
    let name = line(name, Style::Title2, true, p.fg)
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
    container(name).max_width(BOX).into()
}

/// The wallpaper and its veil.
pub fn backdrop<'a, M: 'a>(s: Screen<'a>, active: bool) -> Element<'a, M> {
    let picture: Element<'a, M> = match s.wallpaper {
        Some(handle) => {
            image(handle.clone()).width(Length::Fill).height(Length::Fill).content_fit(ContentFit::Cover).into()
        }
        None => wall::plain(s.look),
    };
    stack![picture, wall::veil(s.wall_dark, active, s.look)].width(Length::Fill).height(Length::Fill).into()
}

/// The date and the time.
pub fn clock<'a, M: 'a>(s: &Screen<'a>) -> Element<'a, M> {
    column![wall::date(s.date, s.wall_dark, s.look), wall::clock(s.time, s.wall_dark, s.look)]
        .spacing(4)
        .align_x(Horizontal::Center)
        .into()
}

fn strip<'a, M: 'static>(s: &Screen<'a>) -> Element<'a, M> {
    let (status, desktop) = (s.status, s.desktop);
    let sheet = sheet(s.look, move |p| {
        let mut items = row![
            line(status.hostname.as_str(), Style::Callout, false, p.fg),
            dot(p),
            match desktop {
                Some(name) => line(name, Style::Callout, false, p.fg).into(),
                None => with_glyph(&ICON_LOCK, 12.5, "Locked", p),
            },
            dot(p),
            glyph(
                if status.network_wireless { &ICON_WIFI } else { &ICON_ETHERNET },
                14.5,
                if status.network_online { p.fg } else { p.off(p.fg, tokens::now().control.dimmed) },
            ),
        ];
        if let Some(b) = status.battery {
            let sign = if b.charging { "+ " } else { "" };
            items = items.push(dot(p)).push(with_glyph(&ICON_BATTERY, 16.0, format!("{sign}{}%", b.percent), p));
        }
        container(items.spacing(10).align_y(Alignment::Center)).center_y(28)
    });
    container(sheet.padding([0, 14]).view())
        .width(Length::Fill)
        .align_x(Horizontal::Right)
        .padding(Padding { top: 16.0, right: 22.0, bottom: 0.0, left: 22.0 })
        .into()
}

fn face<'a, M: 'a>(picture: Option<&'a image::Handle>, initials: &'a str, p: Palette) -> Element<'a, M> {
    match picture {
        Some(handle) => avatar::picture(handle.clone()),
        None => avatar::large(initials, 0, p),
    }
}

/// The program's part of the box, and what is shown beside it.
pub struct Field<'a, M> {
    pub input: Element<'a, M>,
    /// The keyboard's layout, once it is known.
    pub layout: Option<&'a str>,
    pub caps_lock: bool,
    pub empty: bool,
    /// The keyboard is in a dialog over it.
    pub covered: bool,
    /// Which of the three dots is on while the password is looked at.
    pub phase: u8,
    pub submit: M,
}

fn password<'a, M: Clone + 'static>(f: Field<'a, M>, said: Said<'a>, p: Palette) -> Element<'a, M> {
    let state = match said {
        _ if f.covered => WellState::Rest,
        Said::Busy => WellState::Busy,
        Said::Wrong(_) => WellState::Error,
        Said::CapsLock | Said::Note(_) | Said::Warn(_) | Said::Hint(_) => WellState::Focused,
    };
    let mut row = row![f.input].spacing(11).align_y(Alignment::Center);
    if let Some(layout) = f.layout.filter(|l| is_layout(l)) {
        row = row.push(line(layout, Style::Subheadline, true, p.fg_subtle));
    }
    if f.caps_lock {
        row = row.push(glyph(&ICON_CAPS, 15.0, p.fg));
    }
    let go: Element<'a, M> = if said == Said::Busy {
        let dots = ["\u{2022}", "\u{2022}\u{2022}", "\u{2022}\u{2022}\u{2022}"][usize::from(f.phase % 3)];
        container(line(dots, Style::Callout, true, p.fg)).center_x(24).into()
    } else {
        icon_button(ICON_GO.clone(), "Continue", p)
            .no_tip()
            .kind(if f.empty { Kind::Neutral } else { Kind::Primary })
            .size(Size::Inset)
            .on_press(f.submit)
            .view()
    };
    container(well(row.push(go), state, p)).width(BOX).into()
}

/// Whether it is the name of a layout people know (BR, US, PT…), and not of a
/// file of somebody's own ("custom"), which says nothing.
fn is_layout(name: &str) -> bool {
    matches!(name.len(), 2 | 3) && name.bytes().all(|b| b.is_ascii_alphabetic()) || name.eq_ignore_ascii_case("latam")
}

/// The style of the input in the box, which draws none of its own.
pub fn input_style(p: Palette) -> theme::TextInput {
    let look = move || widget::text_input::Appearance {
        background: Background::Color(Color::TRANSPARENT),
        border_radius: 0.0.into(),
        border_offset: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        label_color: p.fg,
        placeholder_color: p.subtle_on(p.control.fill),
        selected_text_color: p.control.on_accent,
        icon_color: Some(p.fg),
        text_color: Some(p.fg),
        selected_fill: p.accent,
    };
    let look = move || Box::new(move |_: &cosmic::Theme| look());
    theme::TextInput::Custom { active: look(), error: look(), hovered: look(), focused: look(), disabled: look() }
}

/// The size of what is typed.
pub fn input_text() -> Pixels {
    Pixels(Style::Body.size())
}

fn said<'a, M: 'a>(said: Said<'a>, p: Palette) -> Element<'a, M> {
    let (text, ink) = match said {
        Said::Wrong(why) => (why, p.danger),
        Said::Busy => ("Authenticating…", p.fg_subtle),
        Said::CapsLock => ("Caps Lock is on", p.warn),
        Said::Warn(why) => (why, p.warn),
        Said::Note(what) => (what, p.accent_text()),
        Said::Hint(how) => (how, p.fg_subtle),
    };
    let text = line(text, Style::Callout, false, ink)
        .wrapping(Wrapping::WordOrGlyph)
        .width(Length::Fill)
        .align_x(Horizontal::Center);
    // It never gets lower than two lines, and grows with a longer one.
    row![widget::Space::new().height(SAID), text].width(BOX).into()
}

fn line<'a>(s: impl Into<Cow<'a, str>> + 'a, style: Style, strong: bool, ink: Color) -> Text<'a> {
    letter::styled(s, style, strong).class(theme::Text::Color(ink))
}

fn glyph<'a, M: 'a>(icon: &svg::Handle, size: f32, ink: Color) -> Element<'a, M> {
    svg(icon.clone())
        .width(size)
        .height(size)
        .class(theme::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(ink) })))
        .into()
}

fn with_glyph<'a, M: 'a>(icon: &svg::Handle, size: f32, text: impl Into<Cow<'a, str>> + 'a, p: Palette) -> Element<'a, M> {
    row![glyph(icon, size, p.fg), line(text, Style::Callout, false, p.fg)].spacing(5).align_y(Alignment::Center).into()
}

fn dot<'a, M: 'a>(p: Palette) -> Element<'a, M> {
    const DOT: f32 = 3.0;
    container(widget::Space::new())
        .width(DOT)
        .height(DOT)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(p.fg_subtle)),
            border: Border { radius: (DOT / 2.0).into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wall(rgb: [u8; 3], w: u32, h: u32) -> Vec<u8> {
        [rgb[0], rgb[1], rgb[2], 255].repeat((w * h) as usize)
    }

    #[test]
    fn the_veil_follows_the_wallpaper() {
        assert_eq!(light_behind_clock(64, 36, &wall([0; 3], 64, 36)), 0.0);
        assert!((light_behind_clock(64, 36, &wall([255; 3], 64, 36)) - 1.0).abs() < 0.001);
        assert!(!wall_is_dark(Some(1.0)) && wall_is_dark(Some(0.0)) && wall_is_dark(None));
    }

    #[test]
    fn only_what_is_behind_the_clock_counts() {
        // White at the bottom, black where the clock is.
        let (w, h) = (100u32, 100u32);
        let mut picture = wall([0; 3], w, h);
        picture[(60 * w * 4) as usize..].fill(255);
        assert_eq!(light_behind_clock(w, h, &picture), 0.0);
    }

    #[test]
    fn a_picture_that_is_cut_short_or_tiny_is_taken_for_dark() {
        assert_eq!(light_behind_clock(100, 100, &[255; 12]), 0.0);
        assert_eq!(light_behind_clock(0, 0, &[]), 0.0);
        let _ = light_behind_clock(1, 1, &[255; 4]);
    }

    /// The screen, to be measured without a display.
    fn with_screen<T>(said: Said<'_>, dark: bool, then: impl FnOnce(Element<'_, ()>, cosmic::Renderer) -> T) -> T {
        use cosmic::iced::core::renderer::Headless;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 13.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let status = SystemStatus { hostname: "lumeos".into(), ..SystemStatus::read() };
        let look = Palette::new(dark, lume_ui::theme::accent(None, dark), 1.0);
        let screen = Screen {
            look,
            wallpaper: None,
            wall_dark: true,
            date: "Tuesday, December 22",
            time: "14:20",
            status: &status,
            desktop: None,
            name: "Ana Braga",
            initials: "AB",
            picture: None,
            said,
        };
        let input = widget::TextInput::new("Enter Password", "").password().size(input_text()).padding(0).style(input_style(look));
        let field = Field { input: input.into(), layout: Some("BR"), caps_lock: said == Said::CapsLock, empty: true, covered: false, phase: 1, submit: () };
        then(super::screen(screen, field, Around { people: None, desktop: None, foot: widget::Space::new().into() }), renderer)
    }

    /// A longer name than the box ends in "…", on its one line, and is drawn
    /// the same again after a change of width as at first.
    #[test]
    fn a_long_name_is_cut_on_one_line_every_time() {
        use cosmic::iced::core::layout::Limits;
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::core::widget::Tree;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 13.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let look = Palette::new(true, lume_ui::theme::accent(None, true), 1.0);
        let measure = |tree: &mut Tree, name: &str, width: f32| {
            let mut name: Element<'_, ()> = super::name(name, look);
            tree.diff(&mut name);
            name.as_widget_mut().layout(tree, &renderer, &Limits::new(cosmic::iced::Size::ZERO, cosmic::iced::Size::new(width, 400.0))).size()
        };
        let long = "Maria Aparecida dos Santos Albuquerque de Vasconcelos";
        let mut tree = Tree::new(&super::name::<()>(long, look));
        let (short, first) = (measure(&mut Tree::new(&super::name::<()>("Ana", look)), "Ana", 600.0), measure(&mut tree, long, 600.0));
        assert!(first.width <= BOX && first.width > short.width, "{first:?}");
        assert_eq!(first.height, short.height, "one line");
        let narrow = measure(&mut tree, long, 150.0);
        assert!(narrow.width <= 150.0 && narrow.height == short.height, "{narrow:?}");
        assert_eq!(measure(&mut tree, long, 600.0), first);
    }

    #[test]
    fn only_a_layout_people_know_is_named() {
        assert!(["BR", "US", "PT", "ARA", "LATAM"].into_iter().all(is_layout));
        assert!(!["CUSTOM", "", "B", "MINE", "B1"].into_iter().any(is_layout));
    }

    /// The boxes of the drawing: 272 for the password, and the sheet around
    /// it, whose height a second line of a message does not change.
    #[test]
    fn the_sheet_is_as_large_as_drawn_and_keeps_its_height() {
        use cosmic::iced::core::layout::{Limits, Node};
        use cosmic::iced::core::widget::Tree;
        fn boxes(node: &Node, out: &mut Vec<cosmic::iced::Size>) {
            out.push(node.size());
            node.children().iter().for_each(|n| boxes(n, out));
        }
        if !on() {
            return;
        }
        let sheet = |said| {
            with_screen(said, true, |mut screen, renderer| {
                let mut tree = Tree::new(&screen);
                let size = cosmic::iced::Size::new(1920.0, 1080.0);
                let node = screen.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(cosmic::iced::Size::ZERO, size));
                let mut all = Vec::new();
                boxes(&node, &mut all);
                assert!(all.iter().any(|s| (s.width, s.height) == (BOX, 50.0)), "no box for the password: {all:?}");
                all.into_iter().find(|s| s.width == BOX + 48.0).expect("no sheet").height
            })
        };
        let hint = sheet(Said::Hint("Press Enter to unlock"));
        assert_eq!(hint, 246.0);
        for said in [Said::Busy, Said::CapsLock, Said::Warn("Package manager and 1 more are preventing a restart right now"), Said::Wrong("The account is locked due to 3 failed logins. (10 minutes left to unlock)")] {
            assert_eq!(sheet(said), hint, "{said:?}");
        }
    }
}
