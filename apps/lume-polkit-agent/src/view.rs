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
use lume_ui::palette::{Palette, READS, mix, over, toward};
use lume_ui::shell::avatar::avatar;
use lume_ui::shell::button::{Kind, Size, button as control};
use lume_ui::shell::field::{WellState, well};
use lume_ui::shell::sheet::{Sheet, card, inset, sheet};
use lume_ui::text::{self as letter, Style};

use crate::dialog::{
    ALERT_SVG, CHECK_SVG, CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, Dialog, LOCK_SVG, Msg, Note, glyph,
};
use crate::request::Identity;

const WIDTH: f32 = 384.0;
const PAD: f32 = 20.0;
/// Around the sheet, for its shadow.
const AIR: f32 = 48.0;
/// The sheet centered in it, with room for all that opens at once.
pub const SURFACE: (u32, u32) = ((WIDTH + 2.0 * AIR) as u32, 880);

const ICON: f32 = 48.0;
/// The most bullets (or echoed characters) that fit beside the user.
const FIELD_SHOWS: usize = 26;
/// The rows of the list of users seen without scrolling, and one's height.
const USERS_SEEN: usize = 4;
const USER_ROW: f32 = 36.0;

fn whole<'a>(d: &'a Dialog, look: &Palette) -> Sheet<'a, Msg> {
    sheet(*look, |p| content(d, &p)).padding(PAD).width(WIDTH)
}

pub fn view<'a>(d: &'a Dialog, look: &Palette, offset_x: f32) -> Element<'a, Msg> {
    // A shake moves it sideways when lume-comp cannot move the surface itself.
    container(whole(d, look))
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
            container(glyph(LOCK_SVG, ICON / 2.0, p.fg)).center(ICON),
            *p,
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
    // While the password is looked at, the box and all in it fade as one thing.
    // `WellState::Busy` fades each of them by itself, and the letter is lost
    // in its disc.
    let faded = d.busy.then(|| faded(p));
    let p = faded.as_ref().unwrap_or(p);
    let state = match (&d.note, d.busy) {
        (Some(Note::Refused(_) | Note::Unavailable), false) => WellState::Error,
        _ => WellState::Focused,
    };
    let answer = Column::with_capacity(2)
        .push(line(who.name.as_str(), Style::Subheadline, p.fg_subtle).wrapping(Wrapping::None))
        .push(typed(d, p))
        .spacing(1)
        .width(Length::Fill)
        .clip(true);
    let mut row = Row::with_capacity(3)
        .push(avatar(who.initial(), d.picked, *p))
        .push(answer)
        .spacing(11)
        .align_y(Alignment::Center);
    if several {
        let open = if d.users_open { CHEVRON_DOWN_SVG } else { CHEVRON_RIGHT_SVG };
        row = row.push(glyph(open, 11.0, p.fg));
    }
    let field: Element<'a, Msg> = well(row.width(Length::Fill), state, *p);
    if several && !d.busy {
        mouse_area(field).on_press(Msg::ToggleUsers).into()
    } else {
        field
    }
}

/// `p` for the box and what is in it while it is busy, as see-through as the
/// drawing has it all together. What is right on the box is that much clearer;
/// a letter is on its disc, so it is drawn as it is seen over the sheet.
fn faded(p: &Palette) -> Palette {
    let share = lume_ui::tokens::now().well.busy;
    let under = p.sheet.solid;
    let mut p = *p;
    let (own, other) = (&mut p.avatar.own, &mut p.avatar.other);
    for c in [&mut p.fg, &mut p.fg_subtle, &mut p.accent, &mut p.control.fill, own, other] {
        c.a *= share;
    }
    for c in [&mut p.avatar.on_own, &mut p.avatar.on_other] {
        *c = mix(under, *c, share);
    }
    p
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
    let y = d.marked.unwrap_or(d.picked) as f32 / (users - 1) as f32;
    let at = cosmic::iced::widget::scrollable::RelativeOffset { x: 0.0, y };
    cosmic::iced::widget::scrollable::snap_to(USERS.clone(), at.into())
}

fn users<'a>(d: &'a Dialog, p: &Palette) -> Element<'a, Msg> {
    card(*p, |p| {
        let rows = d.shown.identities.iter().enumerate().map(|(i, id)| user(id, i, d, &p));
        let rows = Column::with_children(rows.collect::<Vec<_>>());
        if d.shown.identities.len() <= USERS_SEEN {
            return Element::from(rows);
        }
        let rows = scrollable(rows).id(USERS.clone()).direction(lume_ui::thin_scrollbar());
        container(rows).max_height(USER_ROW * (USERS_SEEN as f32 + 0.5)).into()
    })
    .padding(5)
    .width(Length::Fill)
    .into()
}

/// The full name over the login, or the login alone when they are the same.
fn user<'a>(id: &'a Identity, at: usize, d: &Dialog, p: &Palette) -> Element<'a, Msg> {
    let named = id.real_name != id.name;
    let (picked, lit) = (at == d.picked, d.lit() == Some(at));
    let plate = row_plate(p, picked, lit);
    let under = if picked { subtle_on_picked(p) } else { p.fg_subtle };
    let mut names = Column::with_capacity(2)
        .push(line(id.real_name.as_str(), Style::Row, p.fg))
        .width(Length::Fill);
    if named {
        names = names.push(line(id.name.as_str(), Style::Subheadline, under));
    }
    let mut row = Row::with_capacity(3)
        .push(avatar(id.initial(), at, *p))
        .push(names)
        .spacing(9)
        .align_y(Alignment::Center);
    if picked {
        row = row.push(glyph(CHECK_SVG, 12.0, p.mark()));
    }
    let room = if named { 4.0 } else { 0.0 };
    let row = container(row)
        .padding(Padding { left: 4.0, right: 10.0, top: room, bottom: room })
        .align_y(Alignment::Center)
        .width(Length::Fill);
    // A long name grows its row; none is less than the drawing's.
    let row = if named { row } else { row.height(USER_ROW) };
    // Not a button: Tab passes by, or the row with the focus and the one marked
    // could be two.
    let row = row.class(cosmic::style::Container::custom(move |_| container::Style {
        background: plate.map(Into::into),
        border: cosmic::iced::Border {
            radius: lume_ui::tokens::now().control.radius.into(),
            ..Default::default()
        },
        ..container::Style::default()
    }));
    // The one in use is not picked again, which would take what is typed.
    let press = if picked { Msg::ToggleUsers } else { Msg::Pick(at) };
    mouse_area(row).on_enter(Msg::Over(at, true)).on_exit(Msg::Over(at, false)).on_press(press).into()
}

/// What is under a row of the list: the plate of the one in use, a step up
/// while it is lit too, and a veil on any other that is lit.
fn row_plate(p: &Palette, picked: bool, lit: bool) -> Option<Color> {
    match (picked, lit) {
        (true, true) => Some(p.control.row_on_hover),
        (true, false) => Some(p.control.row_on),
        (false, true) => Some(p.card.row_hover),
        (false, false) => None,
    }
}

/// The second line of the row in use, lit or not. [`Palette::subtle_on`] is
/// for what is behind glass and leaves the ink of a solid sheet as it is,
/// which in the dark is just under [`READS`] on this plate.
fn subtle_on_picked(p: &Palette) -> Color {
    let plate = p.control.row_on_hover;
    let card = over(p.sheet.solid, p.sheet.card, p.sheet.card.a);
    toward(p.subtle_on(plate), p.fg, &[over(card, plate, plate.a)], READS)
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

/// A button that is only its words: no plate, and the ring of the other
/// buttons when it has the keyboard's focus. libcosmic's own takes the ring's
/// colour from its theme, not from the accent in use.
fn words(accent: Color) -> cosmic::style::Button {
    use cosmic::widget::button::Style;
    let style = move |focused: bool| {
        let t = &lume_ui::tokens::now().control;
        let mut s = Style::new();
        s.border_radius = t.radius_tiny.into();
        if focused {
            s.border_width = t.focus_gap;
            s.border_color = Color::TRANSPARENT;
            s.outline_width = t.focus_w;
            s.outline_color = accent;
        }
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |focused, _| style(focused)),
        disabled: Box::new(move |_| style(false)),
        hovered: Box::new(move |focused, _| style(focused)),
        pressed: Box::new(move |focused, _| style(focused)),
    }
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
        .class(words(p.accent))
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
    inset(container(rows).padding([9, 12]).width(Length::Fill), *p)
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
        let mut sheet = Element::from(whole(d, &look));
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
        assert_eq!(d.marked, Some(1));
        let went = [true, true, false, false].map(|down| {
            d.step(down);
            d.marked.unwrap()
        });
        assert_eq!(went, [2, 0, 2, 1]);
        assert_eq!(d.picked, 1);
        d.busy = true;
        assert!(!d.step(true));
        let mut alone = Dialog::new(1, Arc::new(crate::manager::tests::shown(1)), 0);
        assert!(!alone.step(true) && !alone.users_open);
    }

    /// The dialog with an app's tree, for keys that go through it.
    fn enter_after_tabs(d: &Dialog, tabs: usize) -> (Vec<Msg>, bool) {
        use cosmic::iced::core::keyboard::{self, Key, Modifiers, key};
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::core::widget::operation::{Outcome, focusable};
        use cosmic::iced::core::{Size, event, mouse, widget::Operation};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 13.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let look = lume_ui::palette::Palette::new(true, cosmic::iced::Color::from_rgb8(1, 2, 3), 1.0);
        let size = Size::new(SURFACE.0 as f32, SURFACE.1 as f32);
        let mut ui = UserInterface::build(view(d, &look, 0.0), size, Cache::default(), &mut renderer);
        for _ in 0..tabs {
            let mut step: Box<dyn Operation<()>> = Box::new(focusable::focus_next());
            loop {
                ui.operate(&renderer, step.as_mut());
                match step.finish() {
                    Outcome::Chain(next) => step = next,
                    _ => break,
                }
            }
        }
        let enter = cosmic::iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(key::Named::Enter),
            modified_key: Key::Named(key::Named::Enter),
            physical_key: key::Physical::Code(key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        });
        let mut said = Vec::new();
        let (_, statuses) = ui.update(&[enter], mouse::Cursor::Unavailable, &mut renderer, &mut cosmic::iced::core::clipboard::Null, &mut said);
        (said, statuses[0] == event::Status::Captured)
    }

    #[test]
    fn enter_takes_the_marked_user_whatever_tab_did() {
        if !lume_ui::tokens::now().nevoa() {
            return;
        }
        use crate::dialog::{Enter, Key};
        use crate::secret::Secret;
        let mut d = Dialog::new(1, Arc::new(crate::manager::tests::shown(3)), 0);
        assert!(d.edit(&Key::Text(Secret::new("typed".into()))));
        d.step(true);
        // On the user in use: the list closes, what is typed stays, nothing is sent.
        assert_eq!(d.enter(), Enter::CloseUsers);
        d.step(true);
        d.step(true);
        assert_eq!(d.enter(), Enter::Pick(2));
        assert_eq!(d.password.chars(), 5);
        // Tab goes to Details, Cancel and Authenticate, and round: never to a user.
        for tabs in 1..=4 {
            let (said, taken) = enter_after_tabs(&d, tabs);
            assert!(taken, "{tabs}");
            assert!(matches!(said[..], [Msg::ToggleDetails | Msg::Cancel | Msg::Submit]), "{tabs}: {said:?}");
        }
        // With no button in focus nobody takes it: it is the list's.
        let (said, taken) = enter_after_tabs(&d, 0);
        assert!(said.is_empty() && !taken);
        d.users_open = false;
        assert_eq!(d.enter(), Enter::Submit);
    }

    /// The dialog after the pointer went from one height of the sheet to the
    /// other, with what each step said done to it, and the rows it came to.
    fn pointed(d: &mut Dialog, way: impl Iterator<Item = u32>) -> Vec<usize> {
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::core::{Event, Point, Size, mouse};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 13.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let look = lume_ui::palette::Palette::new(true, cosmic::iced::Color::from_rgb8(1, 2, 3), 1.0);
        let size = Size::new(SURFACE.0 as f32, SURFACE.1 as f32);
        let (mut cache, mut came) = (Cache::default(), Vec::new());
        for y in way {
            let at = Point::new(size.width / 2.0, y as f32);
            let mut said = Vec::new();
            let mut ui = UserInterface::build(view(d, &look, 0.0), size, cache, &mut renderer);
            let moved = Event::Mouse(mouse::Event::CursorMoved { position: at });
            let _ = ui.update(&[moved], mouse::Cursor::Available(at), &mut renderer, &mut cosmic::iced::core::clipboard::Null, &mut said);
            cache = ui.into_cache();
            for m in said {
                let Msg::Over(row, on) = m else { panic!("{m:?}") };
                d.pointed(row, on);
                // It says twice that the pointer came (`mouse_area`).
                if on && came.last() != Some(&row) {
                    came.push(row);
                }
            }
        }
        came
    }

    #[test]
    fn the_pointer_lights_a_row_and_enter_still_sends() {
        if !lume_ui::tokens::now().nevoa() {
            return;
        }
        use crate::dialog::{Enter, Key};
        use crate::secret::Secret;
        let text = |t: &str| Key::Text(Secret::new(t.into()));
        let mut d = Dialog::new(1, Arc::new(crate::manager::tests::shown(3)), 0);
        assert!(d.edit(&text("typed")));
        d.show_users(true);
        // Down the list and out of it, and up again: one row lit at a time.
        assert_eq!(pointed(&mut d, 0..SURFACE.1), [0, 1, 2]);
        assert_eq!(d.lit(), None);
        assert_eq!(d.enter(), Enter::Submit);
        assert_eq!(pointed(&mut d, (0..SURFACE.1).rev()), [2, 1, 0]);
        assert_eq!(d.lit(), None);
        // Left on another user.
        d.pointed(2, true);
        d.pointed(1, true);
        d.pointed(2, false);
        assert_eq!(d.lit(), Some(1));
        assert_eq!(d.enter(), Enter::Submit);
        // The arrows start from the user in use, and what they mark is what
        // is lit and what Enter takes, wherever the pointer is.
        d.step(true);
        assert_eq!((d.lit(), d.enter()), (Some(1), Enter::Pick(1)));
        d.step(true);
        d.pointed(1, false);
        d.pointed(0, true);
        assert_eq!((d.lit(), d.enter()), (Some(2), Enter::Pick(2)));
        // Typed again: it is sent, and nobody is picked.
        assert!(d.edit(&text("more")));
        assert_eq!(d.enter(), Enter::Submit);
        assert_eq!((d.picked, d.password.chars()), (0, 9));
        d.show_users(false);
        assert_eq!(d.lit(), None);
    }

    /// The one in use is told apart by its plate, not by the check alone, and
    /// is not taken for the one that is lit; all on it still reads.
    #[test]
    fn the_user_in_use_has_a_plate_of_its_own() {
        use lume_ui::palette::{SEEN, contrast};
        if !lume_ui::tokens::now().nevoa() {
            return;
        }
        let mut faint = Vec::new();
        // The set's own accent, and some a user picks: a mid blue is the
        // nearest to the plate in the dark, a yellow in the light.
        // On the solid sheet, and on the glass there is once lume-comp tells it.
        for (accent, dark, glass) in [None, Some("#006ECE"), Some("#F5C211"), Some("#808080")]
            .into_iter()
            .flat_map(|a| [(a, true), (a, false)])
            .flat_map(|(a, dark)| [None, Some(1.0), Some(0.92)].map(|glass| (a, dark, glass)))
        {
            let look = Palette::new(dark, lume_ui::theme::accent(accent, dark), 1.0);
            let look = look.with_popup_material(glass).popup_look(f32::from(u8::from(dark)));
            assert_eq!(look.glass.is_some(), glass.is_some());
            sheet(look, |p| card(p, |p| {
                let on = |picked, lit| row_plate(&p, picked, lit);
                let all = [on(false, false), on(false, true), on(true, false), on(true, true)];
                for (i, a) in all.iter().enumerate() {
                    assert!(all[i + 1..].iter().all(|b| a != b), "{dark} {all:?}");
                }
                let ground = over(p.sheet.solid, p.sheet.card, p.sheet.card.a);
                for plate in [on(true, false), on(true, true)].into_iter().flatten() {
                    let under = over(ground, plate, plate.a);
                    let seen = |ink: Color| contrast(over(under, ink, ink.a), under);
                    let (name, login, check) = (seen(p.fg), seen(subtle_on_picked(&p)), seen(p.mark()));
                    println!("{accent:?} dark={dark} glass={glass:?} name={name:.2} login={login:.2} check={check:.2}");
                    if name < READS || login < READS || check < SEEN {
                        faint.push(format!("{accent:?} dark={dark} glass={glass:?}: {name:.2} {login:.2} {check:.2}"));
                    }
                }
                Element::<Msg>::from(Space::new())
            }));
        }
        assert!(faint.is_empty(), "{faint:#?}");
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
