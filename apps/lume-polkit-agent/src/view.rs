// SPDX-License-Identifier: GPL-3.0-only

//! The dialog as the approved drawing has it (the visual `nevoa`): the app's
//! icon beside "<App> wants to make changes." and polkit's sentence, one box
//! with the user and the password, Details (folded), and Cancel and
//! Authenticate at its end. `Dialog::view` says which drawing is built in;
//! what the dialog holds and does is the same in both.

use std::sync::LazyLock;

use cosmic::Element;
use cosmic::iced::widget::Space;
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::{Alignment, Color, Length, Padding, Pixels};
use cosmic::widget::{Column, Id, Row, button, container, image, mouse_area, scrollable, svg};
use lume_ui::palette::Palette;
use lume_ui::shell::button::{Kind, Size, button as control};
use lume_ui::text::{self as letter, Style};

use crate::dialog::{
    ALERT_SVG, CHECK_SVG, CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, Dialog, LOCK_SVG, Msg, Note, glyph,
};
use crate::request::Identity;
use parts::{Well, avatar, card, inset, sheet, well};

const WIDTH: f32 = 384.0;
const PAD: f32 = 20.0;
/// Around the sheet, for its shadow.
const AIR: f32 = 48.0;
/// The sheet centered in it, with room for all that opens at once.
pub const SURFACE: (u32, u32) = ((WIDTH + 2.0 * AIR) as u32, 760);

const ICON: f32 = 48.0;
/// The most bullets (or echoed characters) that fit beside the user.
const FIELD_SHOWS: usize = 26;
/// The rows of the list of users seen without scrolling, and one's height.
const USERS_SEEN: usize = 4;
const USER_ROW: f32 = 36.0;

pub fn view<'a>(d: &'a Dialog, look: &Palette, offset_x: f32) -> Element<'a, Msg> {
    let sheet = sheet(*look, |p| content(d, &p));
    // A shake moves it sideways when lume-comp cannot move the surface itself.
    container(sheet)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            left: (AIR + offset_x).max(0.0),
            right: (AIR - offset_x).max(0.0),
            ..Padding::ZERO
        })
        .align_y(Alignment::Center)
        .into()
}

fn content<'a>(d: &'a Dialog, p: &Palette) -> Element<'a, Msg> {
    let several = d.shown.identities.len() > 1;
    let ask = match &d.prompt {
        Some(prompt) => prompt.clone(),
        None if several => "Choose a user and enter their password to allow this.".into(),
        None => "Enter your password to allow this.".into(),
    };
    let mut col = Column::with_capacity(16)
        .push(head(d, p))
        .push(gap(14.0))
        .push(line(ask, Style::Callout, p.fg_subtle))
        .push(gap(8.0))
        .push(field(d, p, several));
    if d.users_open {
        col = col.push(gap(6.0)).push(users(d, p));
    }
    if let Some(n) = &d.note {
        col = col.push(gap(8.0)).push(note(n, p));
    }
    col = col.push(gap(12.0)).push(details_head(d, p));
    if d.details_open {
        col = col.push(gap(7.0)).push(details(d, p));
    }
    col.push(gap(16.0)).push(buttons(d, p)).width(Length::Fill).into()
}

/// Who asks, and for what.
fn head<'a>(d: &'a Dialog, p: &Palette) -> Element<'a, Msg> {
    let icon: Element<'a, Msg> = match &d.icon {
        Some(at) if at.extension().is_some_and(|e| e == "svg") => {
            svg(svg::Handle::from_path(at)).width(ICON).height(ICON).into()
        }
        Some(at) => image(image::Handle::from_path(at)).width(ICON).height(ICON).into(),
        // No icon in the theme for the app nor the action.
        None => inset(
            container(glyph(LOCK_SVG, ICON / 2.0, p.fg)).center(ICON).into(),
            p,
        ),
    };
    let title = letter::emphasized(d.shown.title(), Style::Title3)
        .wrapping(Wrapping::WordOrGlyph)
        .class(cosmic::style::Text::Color(p.fg));
    let sentence = line(d.shown.message.as_str(), Style::Body, p.fg_subtle)
        .line_height(leading(Style::Row));
    Row::with_capacity(2)
        .push(icon)
        .push(Column::with_capacity(2).push(title).push(sentence).spacing(4).width(Length::Fill))
        .spacing(14)
        .into()
}

/// The user and what is typed, in one box. It has the keyboard as long as the
/// dialog is up, so its ring is always there.
fn field<'a>(d: &'a Dialog, p: &Palette, several: bool) -> Element<'a, Msg> {
    // The manager never shows a request without users, and `picked` is
    // always one of them; nothing is drawn rather than trusting that.
    let Some(who) = d.shown.identities.get(d.picked) else {
        return Space::new().into();
    };
    let state = match (&d.note, d.busy) {
        (_, true) => Well::Busy,
        (Some(Note::Refused(_) | Note::Unavailable), _) => Well::Error,
        _ => Well::Focused,
    };
    let answer = Column::with_capacity(2)
        .push(line(who.name.as_str(), Style::Subheadline, p.fg_subtle).wrapping(Wrapping::None))
        .push(typed(d, p))
        .spacing(1)
        .width(Length::Fill)
        .clip(true);
    let mut row = Row::with_capacity(3)
        .push(avatar(&who.initial(), d.picked, p))
        .push(answer)
        .spacing(11)
        .align_y(Alignment::Center);
    if several {
        let open = if d.users_open { CHEVRON_DOWN_SVG } else { CHEVRON_RIGHT_SVG };
        row = row.push(glyph(open, 11.0, p.fg));
    }
    let row = container(row)
        .padding(Padding { left: 11.0, right: 13.0, ..Padding::ZERO })
        .center_y(Length::Fill)
        .width(Length::Fill)
        .into();
    let field = well(row, state, p);
    if several && !d.busy {
        mouse_area(field).on_press(Msg::ToggleUsers).into()
    } else {
        field
    }
}

/// Bullets (only their number comes from the password), or the answer itself
/// when the helper asked for one that may be seen, and the caret.
fn typed<'a>(d: &'a Dialog, p: &Palette) -> Element<'a, Msg> {
    let count = if d.busy { d.checking } else { d.password.chars() };
    let one = |s: String, ink: Color| {
        line(s, Style::Body, ink).line_height(leading(Style::Row)).wrapping(Wrapping::None)
    };
    let mut row = Row::with_capacity(FIELD_SHOWS + 2).align_y(Alignment::Center);
    if count == 0 {
        let hint = if d.echo { "Answer" } else { "Password" };
        // The caret before it, as in a text field.
        if !d.busy {
            row = row.push(caret(p)).push(Space::new().width(2));
        }
        return row.push(one(hint.into(), p.fg_subtle)).into();
    }
    if d.echo && !d.busy {
        let s = d.password.as_str();
        let skip = s.chars().count().saturating_sub(FIELD_SHOWS);
        row = row.push(one(s.chars().skip(skip).collect(), p.fg));
    } else {
        for _ in 0..count.min(FIELD_SHOWS) {
            row = row.push(one("\u{2022}".into(), p.fg)).push(Space::new().width(2));
        }
    }
    if !d.busy {
        row = row.push(caret(p));
    }
    row.into()
}

fn caret<'a>(p: &Palette) -> Element<'a, Msg> {
    let ink = p.accent;
    container(Space::new().width(2).height(15))
        .class(cosmic::style::Container::custom(move |_| container::Style {
            background: Some(ink.into()),
            ..container::Style::default()
        }))
        .into()
}

/// The list of users, when it scrolls.
static USERS: LazyLock<Id> = LazyLock::new(Id::unique);

/// Brings the marked row into the part of the list that is seen.
pub fn to_marked<M: Send + 'static>(d: &Dialog) -> cosmic::app::Task<M> {
    let users = d.shown.identities.len();
    if !d.users_open || users <= USERS_SEEN {
        return cosmic::app::Task::none();
    }
    let y = d.marked as f32 / (users - 1) as f32;
    let at = cosmic::iced::widget::scrollable::RelativeOffset { x: 0.0, y };
    cosmic::iced::widget::scrollable::snap_to(USERS.clone(), at.into())
}

fn users<'a>(d: &'a Dialog, p: &Palette) -> Element<'a, Msg> {
    card(*p, |p| {
        let rows = d.shown.identities.iter().enumerate().map(|(i, id)| user(id, i, d, &p));
        let rows = Column::with_children(rows.collect::<Vec<_>>());
        if d.shown.identities.len() <= USERS_SEEN {
            return rows.into();
        }
        let rows = scrollable(rows).id(USERS.clone()).direction(lume_ui::thin_scrollbar());
        container(rows).max_height(USER_ROW * (USERS_SEEN as f32 + 0.5)).into()
    })
}

/// The full name over the login, or the login alone when they are the same.
fn user<'a>(id: &'a Identity, at: usize, d: &Dialog, p: &Palette) -> Element<'a, Msg> {
    let named = id.real_name != id.name;
    let mut names = Column::with_capacity(2)
        .push(line(id.real_name.as_str(), Style::Row, p.fg))
        .width(Length::Fill);
    if named {
        names = names.push(line(id.name.as_str(), Style::Subheadline, p.fg_subtle));
    }
    let mut row = Row::with_capacity(3)
        .push(avatar(&id.initial(), at, p))
        .push(names)
        .spacing(9)
        .align_y(Alignment::Center);
    if at == d.picked {
        row = row.push(glyph(CHECK_SVG, 12.0, p.accent));
    }
    let room = if named { 4.0 } else { 0.0 };
    let row = container(row)
        .padding(Padding { left: 4.0, right: 10.0, top: room, bottom: room })
        .align_y(Alignment::Center)
        .width(Length::Fill);
    // A long name grows its row; none is less than the drawing's.
    let row = if named { row } else { row.height(USER_ROW) };
    let (ink, hover, pressed) = (p.fg, p.card.row_hover, p.card.row_pressed);
    // Where the arrows are, once they have left the user in use.
    let rest = if at == d.marked && d.marked != d.picked { hover } else { Color::TRANSPARENT };
    let style = move |veil: Color| {
        let mut s = button::Style::new();
        s.background = Some(veil.into());
        s.border_radius = lume_ui::tokens::now().control.radius.into();
        s.text_color = Some(ink);
        s
    };
    button::custom(row)
        .padding(0)
        .width(Length::Fill)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(Color::TRANSPARENT)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .on_press(Msg::Pick(at))
        .into()
}

fn note<'a>(n: &'a Note, p: &Palette) -> Element<'a, Msg> {
    let (said, wrong) = match n {
        Note::Refused(Some(t)) => (t.as_str(), true),
        Note::Refused(None) => ("Incorrect password. Try again.", true),
        Note::Pam { text, error } => (text.as_str(), *error),
        Note::Unavailable => ("Authentication is unavailable right now.", true),
    };
    let ink = if wrong { p.danger } else { p.fg_subtle };
    let mut row = Row::with_capacity(2).spacing(6).align_y(Alignment::Center);
    if wrong {
        row = row.push(glyph(ALERT_SVG, 13.0, ink));
    }
    row.push(line(said, Style::Callout, ink).width(Length::Fill)).into()
}

fn details_head<'a>(d: &Dialog, p: &Palette) -> Element<'a, Msg> {
    let open = if d.details_open { CHEVRON_DOWN_SVG } else { CHEVRON_RIGHT_SVG };
    let label = letter::emphasized("Details", Style::Callout)
        .class(cosmic::style::Text::Color(p.fg_subtle));
    let head = Row::with_capacity(2)
        .push(glyph(open, 9.0, p.fg_subtle))
        .push(label)
        .spacing(5)
        .align_y(Alignment::Center);
    button::custom(head)
        .padding(0)
        .class(cosmic::style::Button::Text)
        .on_press(Msg::ToggleDetails)
        .into()
}

fn details<'a>(d: &'a Dialog, p: &Palette) -> Element<'a, Msg> {
    let s = &d.shown;
    let mut rows: Vec<(&str, &str, bool)> = vec![("Action", &s.action_id, true)];
    if let Some(v) = &s.vendor {
        rows.push(("Vendor", v, false));
    }
    if let Some(v) = &s.program {
        rows.push(("Program", v, true));
    }
    if !s.requester.chain.is_empty() {
        rows.push(("Requested by", &s.requester.chain, true));
    }
    let rows = rows.into_iter().map(|(name, value, code)| {
        let value = if code {
            letter::mono(value, Style::GroupTitle)
        } else {
            letter::text(value, Style::Subheadline).line_height(leading(Style::GroupTitle))
        };
        let name = line(name, Style::Subheadline, p.fg_subtle)
            .line_height(leading(Style::GroupTitle))
            .width(84);
        Row::with_capacity(2)
            .push(name)
            .push(
                value
                    .wrapping(Wrapping::WordOrGlyph)
                    .class(cosmic::style::Text::Color(p.fg))
                    .width(Length::Fill),
            )
            .spacing(8)
            .into()
    });
    let rows = Column::with_children(rows.collect::<Vec<Element<'a, Msg>>>()).spacing(3);
    inset(container(rows).padding([9, 12]).width(Length::Fill).into(), p)
}

fn buttons<'a>(d: &Dialog, p: &Palette) -> Element<'a, Msg> {
    let ready = !d.busy && !d.password.is_empty();
    let label = if d.busy { "Checking…" } else { "Authenticate" };
    Row::with_capacity(3)
        .push(Space::new().width(Length::Fill))
        .push(control("Cancel", *p).size(Size::Large).on_press(Msg::Cancel).view())
        .push(Space::new().width(10))
        .push(
            control(label, *p)
                .kind(Kind::Primary)
                .size(Size::Large)
                .on_press_maybe(ready.then_some(Msg::Submit))
                .view(),
        )
        .into()
}

/// `s` in `style`, broken where it must be.
fn line<'a>(
    s: impl Into<std::borrow::Cow<'a, str>> + 'a,
    style: Style,
    ink: Color,
) -> cosmic::widget::Text<'a, cosmic::Theme> {
    letter::text(s, style)
        .wrapping(Wrapping::WordOrGlyph)
        .class(cosmic::style::Text::Color(ink))
}

/// The line of another style, where the drawing opens a text's own.
fn leading(style: Style) -> LineHeight {
    LineHeight::Absolute(Pixels(style.line_height()))
}

fn gap<'a>(h: f32) -> Element<'a, Msg> {
    Space::new().height(h).into()
}

/// Until lume-ui has them (F95's piece 3b), under its names: `shell::sheet`'s
/// `sheet`, `card` and `inset`, `shell::field::well`, `shell::avatar`. Then
/// only these bodies go.
mod parts {
    use super::{Element, Msg, PAD, WIDTH};
    use cosmic::iced::{Alignment, Border, Color};
    use cosmic::widget::container;
    use lume_ui::palette::Palette;
    use lume_ui::shell::card::{CARD_RADIUS, PLATE_RADIUS};
    use lume_ui::text::{self as letter, Style};
    use lume_ui::tokens;

    /// `field::WellState`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Well {
        Focused,
        Error,
        Busy,
    }

    pub fn sheet<'a>(p: Palette, content: impl FnOnce(Palette) -> Element<'a, Msg>) -> Element<'a, Msg> {
        let inside: Element<'a, Msg> = container(content(p)).padding(PAD).width(WIDTH).into();
        match p.glass {
            Some(g) => lume_ui::frame::framed(inside, p.card.bg, CARD_RADIUS, p.card.frame, g.contact[0])
                .and_shadow(g.contact[1])
                .into(),
            None => lume_ui::shell::card::card(inside, p, WIDTH),
        }
    }

    pub fn card<'a>(p: Palette, content: impl FnOnce(Palette) -> Element<'a, Msg>) -> Element<'a, Msg> {
        filled(container(content(p)).padding(5), p.plate, PLATE_RADIUS, (0.0, Color::TRANSPARENT))
    }

    pub fn inset<'a>(content: Element<'a, Msg>, p: &Palette) -> Element<'a, Msg> {
        filled(container(content), p.control.fill, tokens::now().field.radius, (0.0, Color::TRANSPARENT))
    }

    pub fn well<'a>(content: Element<'a, Msg>, state: Well, p: &Palette) -> Element<'a, Msg> {
        let t = &tokens::now().field;
        let ring = if state == Well::Error { p.danger } else { p.accent };
        filled(container(content).height(50), p.control.fill, t.radius, (t.focus_w, ring))
    }

    pub fn avatar<'a>(initial: &str, at: usize, p: &Palette) -> Element<'a, Msg> {
        let (ground, ink) = if at == 0 { (p.fg, p.card.bg) } else { (p.accent, p.control.on_accent) };
        let letter = letter::emphasized(initial.to_string(), Style::Callout)
            .class(cosmic::style::Text::Color(Color { a: 1.0, ..ink }));
        let size = 28.0;
        let round = container(letter).width(size).height(size).align_x(Alignment::Center).align_y(Alignment::Center);
        filled(round, ground, size / 2.0, (0.0, Color::TRANSPARENT))
    }

    fn filled<'a>(
        content: cosmic::widget::Container<'a, Msg, cosmic::Theme>,
        ground: Color,
        round: f32,
        (width, color): (f32, Color),
    ) -> Element<'a, Msg> {
        content
            .class(cosmic::style::Container::custom(move |_| container::Style {
                background: Some(ground.into()),
                border: Border { radius: round.into(), width, color },
                ..container::Style::default()
            }))
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// How high the sheet is with all that is open in `d`.
    fn height(d: &Dialog) -> f32 {
        use cosmic::iced::Size;
        use cosmic::iced::core::layout::Limits;
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::core::widget::Tree;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 13.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let look = lume_ui::palette::Palette::new(true, cosmic::iced::Color::from_rgb8(1, 2, 3), 1.0);
        let mut sheet = sheet(look, |p| content(d, &p));
        let mut tree = Tree::new(&sheet);
        let limits = Limits::new(Size::ZERO, Size::new(SURFACE.0 as f32, f32::INFINITY));
        sheet.as_widget_mut().layout(&mut tree, &renderer, &limits).size().height
    }

    #[test]
    fn the_arrows_go_round_the_users() {
        let mut d = Dialog::new(1, Arc::new(crate::manager::tests::shown(3)), 1);
        if !lume_ui::tokens::now().nevoa() {
            // Today's drawing has no row to show where they are.
            assert!(!d.step(true) && !d.users_open);
            return;
        }
        assert!(d.step(true) && d.users_open);
        assert_eq!(d.marked, 1);
        let went: Vec<usize> = [true, true, false, false].map(|down| { d.step(down); d.marked }).into();
        assert_eq!(went, [2, 0, 2, 1]);
        assert_eq!(d.picked, 1);
        d.busy = true;
        assert!(!d.step(true));
        let mut alone = Dialog::new(1, Arc::new(crate::manager::tests::shown(1)), 0);
        assert!(!alone.step(true) && !alone.users_open);
    }

    #[test]
    fn all_that_opens_at_once_fits_in_the_surface() {
        let mut shown = crate::manager::tests::shown(9);
        shown.message = "Authentication is required to change something of the system. ".repeat(5);
        shown.message.truncate(300);
        shown.action_id = "org.example.a-long-name.of-an-action".repeat(4);
        shown.vendor = Some("The Example Project".into());
        shown.program = Some("/usr/lib/example/a-program-with-a-long-name --and --its --arguments".into());
        let mut d = Dialog::new(1, Arc::new(shown), 0);
        let closed = height(&d);
        d.details_open = true;
        d.users_open = true;
        d.note = Some(Note::Pam { text: "Touch the reader, or type the password instead. ".repeat(3), error: true });
        let open = height(&d);
        assert!(open > closed + 200.0, "{closed} {open}");
        assert!(open + AIR <= SURFACE.1 as f32, "{open}");
    }
}
