// SPDX-License-Identifier: GPL-3.0-only
//! The menu card every menu of the Files draws, as macOS Tahoe's Finder does
//! (2026-12-11, the owner's pick for the suite): 24 pt rows, a 5 pt inset,
//! the row under the pointer filled with the accent and lettered white (the
//! shortcut too), shortcuts in grey on the right, submenus
//! opening in cascade beside their row. Opaque: no glass.
//!
//! The pointer's row is kept by the menu's owner (`on_hover`), since the
//! shortcut turns white with its row and a button's style cannot reach it.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding};
use cosmic::widget;

use lume_ui::text::Style;

use crate::Message;
use crate::look;

/// Tahoe's menu measures: the suite's (`lume_ui::tokens::menu`) and the
/// Files' own few on top.
pub mod metrics {
    pub use lume_ui::tokens::menu::*;
    /// The check (or icon) column, and its gap to the text.
    pub const LEAD_W: f32 = ICON_COL;
    pub const LEAD_GAP: f32 = ICON_GAP;
    pub const SECTION_H: f32 = 20.0;
    /// Between a label and its shortcut, at the least.
    #[allow(dead_code)]
    pub const ACCEL_GAP: f32 = 28.0;
    /// Uniform fixed card width across all menus regardless of item label length.
    pub const FIXED_W: f32 = 248.0;
    /// The same in the new look, which spells the shortcuts in words.
    pub const NEW_W: f32 = 276.0;
}
use metrics::*;

/// A submenu that opens in cascade beside its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sub {
    SortBy,
    GroupBy,
    Share,
    NewDocument,
    OpenWith,
}

/// What the pointer did over a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hover {
    /// Entered row `.0`; `.1` is the submenu that row opens, if any.
    Enter(u8, Option<Sub>),
    /// Left the card.
    Exit,
}

/// One row of a card.
pub enum Row<'a> {
    Action {
        label: Cow<'static, str>,
        /// Optional macOS Tahoe SF Symbol shown in the leading icon column.
        icon: Option<lume_ui::symbol::Symbol>,
        accel: &'static str,
        /// `None`: drawn dimmed and deaf.
        message: Option<Message>,
        /// A check in the state column: `Some(true)` checked.
        check: Option<bool>,
    },
    /// Opens `sub` beside it (on click).
    Sub {
        label: &'static str,
        icon: Option<lume_ui::symbol::Symbol>,
        sub: Sub,
        open: bool,
    },
    Section(&'static str),
    Separator,
    /// Anything else (the view menu's Icon Size row), `height` tall.
    Widget(Element<'a, Message>, f32),
}

impl Row<'_> {
    #[allow(dead_code)]
    pub fn action(label: &'static str, accel: &'static str, message: Message) -> Self {
        Row::Action { label: Cow::Borrowed(label), icon: None, accel, message: Some(message), check: None }
    }

    pub fn action_icon(
        label: &'static str,
        icon: lume_ui::symbol::Symbol,
        accel: &'static str,
        message: Message,
    ) -> Self {
        Row::Action { label: Cow::Borrowed(label), icon: Some(icon), accel, message: Some(message), check: None }
    }

    pub fn sub_icon(label: &'static str, icon: lume_ui::symbol::Symbol, sub: Sub, open: bool) -> Self {
        Row::Sub { label, icon: Some(icon), sub, open }
    }

    pub fn disabled(label: &'static str, accel: &'static str) -> Self {
        Row::Action { label: Cow::Borrowed(label), icon: None, accel, message: None, check: None }
    }

    pub fn check(label: &'static str, accel: &'static str, checked: bool, message: Message) -> Self {
        Row::Action { label: Cow::Borrowed(label), icon: None, accel, message: Some(message), check: Some(checked) }
    }

    /// Whether the keyboard stops on it, as the pointer lights it.
    fn takes(&self) -> bool {
        matches!(self, Row::Action { message: Some(_), .. } | Row::Sub { .. })
    }

    fn has_lead(&self) -> bool {
        matches!(
            self,
            Row::Action { check: Some(_), .. }
                | Row::Action { icon: Some(_), .. }
                | Row::Sub { icon: Some(_), .. }
        )
    }
}

fn fg(theme: &cosmic::Theme) -> Color {
    theme.cosmic().on_bg_color().into()
}

fn grey(theme: &cosmic::Theme) -> Color {
    Color { a: 0.5, ..fg(theme) }
}

fn on_accent(theme: &cosmic::Theme) -> Color {
    theme.cosmic().accent.on.into()
}

fn text<'a>(s: impl Into<Cow<'a, str>>, color: Color) -> widget::Text<'a, cosmic::Theme> {
    let s: Cow<'a, str> = s.into();
    lume_ui::text::body(s)
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .class(cosmic::style::Text::Color(color))
}

fn sf_glyph<'a>(s: lume_ui::symbol::Symbol, size: f32, weight: cosmic::iced::font::Weight, color: Color) -> Element<'a, Message> {
    lume_ui::symbol::symbol(s, size, weight)
        .class(cosmic::style::Text::Color(color))
        .into()
}

/// Uniform fixed card width regardless of text length (long labels truncate cleanly).
pub fn natural_width(_rows: &[Row<'_>]) -> f32 {
    if look::nevoa() { NEW_W } else { FIXED_W }
}

/// Where a key takes the keyboard to in a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Down,
    Up,
    First,
    Last,
}

/// The row a key goes to from the one lit, past those that do nothing and
/// around the ends.
pub fn step(rows: &[Row<'_>], from: Option<u8>, step: Step) -> Option<u8> {
    let takes = || (0..).zip(rows).filter(|(_, row)| row.takes()).map(|(i, _): (u8, _)| i);
    let (first, last) = (takes().next(), takes().last());
    match (step, from) {
        (Step::Down, Some(from)) => takes().find(|&i| i > from).or(first),
        (Step::Up, Some(from)) => takes().take_while(|&i| i < from).last().or(last),
        (Step::First, _) | (Step::Down, None) => first,
        (Step::Last, _) | (Step::Up, None) => last,
    }
}

/// How far the rows of a card `height` tall scroll for `row` to be in their
/// middle, if they do.
pub fn scroll_for(rows: &[Row<'_>], row: u8, height: Option<f32>) -> Option<f32> {
    // In the new look what is over the lines does not scroll with them.
    let over = if look::nevoa() { rows.iter().take_while(|r| matches!(r, Row::Widget(..))).count() } else { 0 };
    let (begins, over_h) = (row_top(rows, over), row_top(rows, over) - CARD_PAD);
    let seen = height? - 2.0 * CARD_PAD - over_h;
    Some((row_top(rows, usize::from(row)) - begins - (seen - ROW_H) / 2.0).max(0.0))
}

/// How far down the card row `index` starts (for a cascade beside it).
pub fn row_top(rows: &[Row<'_>], index: usize) -> f32 {
    CARD_PAD
        + rows
            .iter()
            .take(index)
            .map(|row| match row {
                Row::Separator => 2.0 * SEP_GAP + SEP_H,
                Row::Section(_) if look::nevoa() => {
                    let [top, _, bottom] = lume_ui::tokens::now().menu.header_pad;
                    Style::Subheadline.line_height() + top + bottom
                }
                Row::Section(_) => SECTION_H,
                Row::Widget(_, h) => *h,
                _ => ROW_H,
            })
            .sum::<f32>()
}

/// The card, `width` wide, with `hover` lit; `on_hover` reports the pointer.
/// When `max_height` is `Some(h)`, the rows scroll inside `h` so the card
/// never pushes a parent menu upward.
pub fn card<'a>(
    rows: Vec<Row<'a>>,
    width: f32,
    hover: Option<u8>,
    on_hover: impl Fn(Hover) -> Message + 'a,
) -> Element<'a, Message> {
    card_capped(rows, width, hover, None, None, on_hover)
}

pub fn card_capped<'a>(
    rows: Vec<Row<'a>>,
    width: f32,
    hover: Option<u8>,
    max_height: Option<f32>,
    scroll_id: Option<widget::Id>,
    on_hover: impl Fn(Hover) -> Message + 'a,
) -> Element<'a, Message> {
    if look::nevoa() {
        return new_card(rows, width, hover, max_height, scroll_id, on_hover);
    }
    let lead = rows.iter().any(Row::has_lead);
    let theme = cosmic::theme::active();
    let (fg, grey, on_accent) = (fg(&theme), grey(&theme), on_accent(&theme));
    let mut column = widget::column::with_capacity(rows.len());
    for (i, row) in rows.into_iter().enumerate() {
        let lit = hover == Some(i as u8);
        let opens = if let Row::Sub { sub, .. } = &row { Some(*sub) } else { None };
        let el: Element<'a, Message> = match row {
            Row::Separator => widget::container(
                widget::container(widget::Space::new())
                    .width(Length::Fill)
                    .height(SEP_H)
                    .class(cosmic::style::Container::Custom(Box::new(move |_: &cosmic::Theme| {
                        cosmic::iced::widget::container::Style {
                            background: Some(Background::Color(Color { a: 0.10, ..fg })),
                            ..Default::default()
                        }
                    }))),
            )
            .padding([SEP_GAP, TEXT_PAD_L])
            .into(),
            Row::Section(title) => widget::container(
                lume_ui::text::emphasized(title, lume_ui::text::Style::Subheadline)
                    .class(cosmic::style::Text::Color(grey)),
            )
            .height(SECTION_H)
            .align_y(Alignment::End)
            .padding([0.0, TEXT_PAD_L, 3.0, TEXT_PAD_L])
            .into(),
            Row::Widget(el, height) => widget::container(el).height(height).width(Length::Fill).into(),
            Row::Action { label, icon, accel, message, check } => {
                let enabled = message.is_some();
                let lit = lit && enabled;
                let (fg_c, grey_c) = if lit {
                    (on_accent, on_accent)
                } else if enabled {
                    (fg, grey)
                } else {
                    (grey, grey)
                };
                let mut line = widget::row::with_capacity(4).align_y(Alignment::Center);
                if lead {
                    let glyph: Element<'a, Message> = if check == Some(true) {
                        sf_glyph(
                            lume_ui::symbol::sym::CHECKMARK,
                            11.5,
                            cosmic::iced::font::Weight::Semibold,
                            fg_c,
                        )
                    } else if let Some(s) = icon {
                        sf_glyph(s, 13.5, cosmic::iced::font::Weight::Normal, fg_c)
                    } else {
                        widget::Space::new().into()
                    };
                    line = line.push(widget::container(glyph).width(LEAD_W).center_x(LEAD_W));
                    line = line.push(widget::Space::new().width(LEAD_GAP));
                }
                line = line.push(widget::container(text(label, fg_c)).width(Length::Fill).clip(true));
                if !accel.is_empty() {
                    line = line.push(text(accel, grey_c));
                }
                let row = lit_row(line.into(), lit, false, message.map(chosen));
                match check {
                    Some(it_is) => lume_ui::told::ticked(it_is, row),
                    None => row,
                }
            }
            Row::Sub { label, icon, sub, open } => {
                // Only one solid accent row at a time: when a submenu is open
                // while the pointer has moved elsewhere, show a soft neutral
                // tint instead of double-blue ghosting.
                let soft = open && !lit;
                let fg_c = if lit { on_accent } else { fg };
                let chev_c = if lit { on_accent } else { grey };
                let mut line = widget::row::with_capacity(4).align_y(Alignment::Center);
                if lead {
                    let glyph: Element<'a, Message> = match icon {
                        Some(s) => sf_glyph(s, 13.5, cosmic::iced::font::Weight::Normal, fg_c),
                        None => widget::Space::new().into(),
                    };
                    line = line.push(widget::container(glyph).width(LEAD_W).center_x(LEAD_W));
                    line = line.push(widget::Space::new().width(LEAD_GAP));
                }
                line = line
                    .push(text(label, fg_c).width(Length::Fill))
                    .push(sf_glyph(
                        lume_ui::symbol::sym::CHEVRON_RIGHT,
                        10.5,
                        cosmic::iced::font::Weight::Semibold,
                        chev_c,
                    ));
                lit_row(line.into(), lit, soft, Some(Message::MenuSubToggle(sub)))
            }
        };
        column = column.push(widget::mouse_area(el).on_enter(on_hover(Hover::Enter(i as u8, opens))));
    }
    let body: Element<'a, Message> = match max_height {
        Some(max_h) => {
            let rows = widget::scrollable(column).height(Length::Fixed((max_h - 2.0 * CARD_PAD).max(ROW_H)));
            match scroll_id {
                Some(id) => rows.id(id).into(),
                None => rows.into(),
            }
        }
        None => column.into(),
    };
    let card = widget::container(body)
        .width(width)
        .padding(CARD_PAD)
        .class(cosmic::style::Container::Custom(Box::new(|theme: &cosmic::Theme| {
            let cosmic = theme.cosmic();
            let dark = cosmic.is_dark;
            let fg: Color = cosmic.on_bg_color().into();
            // Unified LumeOS popup surface: real Wayland `xdg_popup` gets native
            // Hyprland Kawase blur (`decoration:blur:popups = true`) when Blur is on,
            // and crisp opaque fill when Blur is off.
            let surface = lume_ui::palette::PopupSurface::current(dark);
            let bg = surface.bg;
            let edge = if dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.16)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.14)
            };
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                icon_color: Some(fg),
                border: Border { radius: CARD_RADIUS.into(), width: 1.0, color: edge },
                ..Default::default()
            }
        })));
    // Presses and scroll wheel events over the menu keep it open and never scroll beneath.
    widget::mouse_area(card)
        .only_covers()
        .on_press(Message::None)
        .on_right_press(Message::None)
        .on_scroll(|_| Message::None)
        .on_exit(on_hover(Hover::Exit))
        .into()
}

/// The menu of `rows` as lume-ui draws it. One row is lit: the pointer's, or
/// with the pointer out of the card the one whose submenu is open.
fn new_card<'a>(
    rows: Vec<Row<'a>>,
    width: f32,
    hover: Option<u8>,
    max_height: Option<f32>,
    scroll_id: Option<widget::Id>,
    on_hover: impl Fn(Hover) -> Message + 'a,
) -> Element<'a, Message> {
    let left = on_hover(Hover::Exit);
    // The row there is over the lines is no line.
    let over = rows.iter().filter(|r| matches!(r, Row::Widget(..))).count();
    let menu = new_menu(rows, look::popup_palette(), width, hover.and_then(|row| usize::from(row).checked_sub(over)), max_height)
        .on_pointer(move |line| on_hover(Hover::Enter((line + over) as u8, None)));
    let menu = match scroll_id {
        Some(id) => menu.scroll_id(id),
        None => menu,
    };
    widget::mouse_area(menu)
        .only_covers()
        .on_press(Message::None)
        .on_right_press(Message::None)
        .on_scroll(|_| Message::None)
        .on_exit(left)
        .into()
}

fn new_menu<'a>(rows: Vec<Row<'a>>, palette: lume_ui::palette::Palette, width: f32, hover: Option<usize>, max_height: Option<f32>) -> lume_ui::shell::menu::Menu<'a, Message> {
    use lume_ui::shell::menu;
    let glyph = |s| crate::look::glyph(s, 14.0);
    let mut above = None;
    let mut open_row = None;
    let mut lines: Vec<menu::Line<'a, Message>> = Vec::with_capacity(rows.len());
    for row in rows {
        lines.push(match row {
            Row::Separator => menu::separator(),
            Row::Section(title) => menu::header(title),
            // The one there is comes first, over the lines.
            Row::Widget(content, height) => {
                above = Some((content, height));
                continue;
            }
            Row::Action { label, icon, accel, message, check } => {
                let enabled = message.is_some();
                let mut item = menu::item(label, message.map_or(Message::None, chosen)).enabled(enabled);
                if let Some(it_is) = check {
                    item = item.checked(it_is);
                }
                if let Some(icon) = icon.filter(|_| check != Some(true)) {
                    item = item.icon(glyph(icon));
                }
                if !accel.is_empty() {
                    item = item.key(accel);
                }
                item.into()
            }
            Row::Sub { label, icon, sub, open } => {
                if open {
                    open_row = Some(lines.len());
                }
                let mut item = menu::item(label, Message::MenuSubToggle(sub)).sub();
                if let Some(icon) = icon {
                    item = item.icon(glyph(icon));
                }
                item.into()
            }
        });
    }
    let over = above.as_ref().map_or(0.0, |(_, height)| *height);
    let mut menu = menu::menu(lines, palette).width(width).marks_left().lit(hover.or(open_row));
    if let Some((content, height)) = above {
        menu = menu.above(content, height);
    }
    match max_height {
        Some(most) => menu.scroll((most - 2.0 * CARD_PAD - over).max(ROW_H)),
        None => menu,
    }
}

/// What choosing a row sends. A choice made in place (a sort, a toggle)
/// leaves the menu open, as the Finder's view options do.
pub fn chosen(message: Message) -> Message {
    match message {
        Message::MenuStay(inner) => *inner,
        message => Message::MenuAction(Box::new(message)),
    }
}

/// A row's highlight: solid accent when `lit`, soft neutral tint when `soft`.
fn lit_row<'a>(line: Element<'a, Message>, lit: bool, soft: bool, on_press: Option<Message>) -> Element<'a, Message> {
    let row = widget::container(line)
        .width(Length::Fill)
        .height(ROW_H)
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, right: TEXT_PAD_R, bottom: 0.0, left: TEXT_PAD_L })
        .class(cosmic::style::Container::Custom(Box::new(move |theme: &cosmic::Theme| {
            let bg = if lit {
                Some(Background::Color(theme.cosmic().accent_color().into()))
            } else if soft {
                let mut c: Color = theme.cosmic().on_bg_color().into();
                c.a = 0.08;
                Some(Background::Color(c))
            } else {
                None
            };
            cosmic::iced::widget::container::Style {
                background: bg,
                border: Border { radius: HIGHLIGHT_RADIUS.into(), ..Default::default() },
                ..Default::default()
            }
        })));
    let area = widget::mouse_area(row);
    match on_press {
        Some(m) => area.on_press(m).into(),
        None => area.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_ui::symbol::sym;

    fn rows<'a>() -> Vec<Row<'a>> {
        vec![
            Row::Widget(widget::Space::new().into(), 35.0),
            Row::Separator,
            Row::Section("Sort By"),
            Row::check("A-Z", "", true, Message::None),
            Row::disabled("No Templates", ""),
            Row::sub_icon("Share", sym::EYE, Sub::Share, true),
            Row::action_icon("Open", sym::EYE, "Enter", Message::Open),
        ]
    }

    /// The keys stop where a press does something, and go around the ends.
    #[test]
    fn the_keys_go_from_row_to_row() {
        let rows = rows();
        let go = |from, to| step(&rows, from, to);
        assert_eq!([go(None, Step::Down), go(Some(3), Step::Down), go(Some(5), Step::Down), go(Some(6), Step::Down)], [Some(3), Some(5), Some(6), Some(3)]);
        assert_eq!([go(None, Step::Up), go(Some(6), Step::Up), go(Some(5), Step::Up), go(Some(3), Step::Up)], [Some(6), Some(5), Some(3), Some(6)]);
        assert_eq!([go(Some(5), Step::First), go(Some(5), Step::Last)], [Some(3), Some(6)]);
        // From one that is lit and does nothing.
        assert_eq!([go(Some(4), Step::Down), go(Some(4), Step::Up)], [Some(5), Some(3)]);
        assert_eq!(step(&[Row::disabled("No Templates", "")], None, Step::Down), None);
        // One that scrolls has the row in sight.
        let many: Vec<_> = (0..40).map(|_| Row::action("Open", "", Message::Open)).collect();
        let seen = 200.0 - 2.0 * CARD_PAD;
        for row in 0..40 {
            let y = row_top(&many, usize::from(row)) - CARD_PAD;
            let at = scroll_for(&many, row, Some(200.0)).expect("it scrolls").min(40.0 * ROW_H - seen);
            assert!(at <= y && y + ROW_H <= at + seen, "{row}: {y} at {at}");
        }
        assert_eq!(scroll_for(&many, 3, None), None);
    }

    /// The popup is made as big as `row_top` says, before it is drawn.
    #[test]
    fn a_menu_is_as_tall_as_its_popup() {
        if !look::nevoa() {
            return;
        }
        let (all, menu) = (rows(), new_menu(rows(), look::popup_palette(), NEW_W, None, None));
        assert_eq!(menu.height(), row_top(&all, all.len()) + CARD_PAD);
        // The widget is over the lines: they are one place earlier.
        for i in 1..all.len() {
            assert_eq!(menu.line_y(i - 1), row_top(&all, i), "row {i}");
        }
        assert_eq!(new_menu(rows(), look::popup_palette(), NEW_W, None, Some(120.0)).height(), 120.0);
    }

    /// What the card sends for `events`, each with the pointer where it is.
    fn sent(events: &[(cosmic::iced::Event, cosmic::iced::Point)]) -> Vec<Message> {
        sent_by(events, |_| Message::None)
    }

    fn sent_by(events: &[(cosmic::iced::Event, cosmic::iced::Point)], on_hover: fn(Hover) -> Message) -> Vec<Message> {
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::{Size, mouse};
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let all = rows();
        let size = Size::new(NEW_W, row_top(&all, all.len()) + CARD_PAD);
        let card = card(all, NEW_W, None, on_hover);
        let mut ui = UserInterface::build(card, size, Cache::default(), &mut renderer);
        let mut messages = Vec::new();
        for (event, at) in events {
            let _ = ui.update(
                std::slice::from_ref(event),
                mouse::Cursor::Available(*at),
                &mut renderer,
                &mut cosmic::iced::advanced::clipboard::Null,
                &mut messages,
            );
        }
        messages.retain(|m| !matches!(m, Message::None));
        messages
    }

    #[test]
    fn only_a_click_begun_and_ended_on_a_row_chooses_it() {
        use cosmic::iced::mouse::{Button, Event::*};
        use cosmic::iced::{Event, Point};
        if !look::nevoa() {
            return;
        }
        let all = rows();
        let open = Point::new(NEW_W / 2.0, row_top(&all, all.len() - 1) + ROW_H / 2.0);
        let check = Point::new(NEW_W / 2.0, row_top(&all, 3) + ROW_H / 2.0);
        let outside = Point::new(NEW_W + 40.0, -40.0);
        let mouse = |e| Event::Mouse(e);
        // The click that opened the menu ends over a row, with either button.
        for button in [Button::Left, Button::Right] {
            assert!(sent(&[(mouse(CursorMoved { position: open }), open), (mouse(ButtonReleased(button)), open)]).is_empty());
        }
        let (press, release) = (mouse(ButtonPressed(Button::Left)), mouse(ButtonReleased(Button::Left)));
        // Dragged off the row: given up, out of the menu or on another row.
        assert!(sent(&[(press.clone(), open), (release.clone(), outside)]).is_empty());
        assert!(sent(&[(press.clone(), open), (release.clone(), check)]).is_empty());
        let chosen = sent(&[(press, open), (release, open)]);
        assert!(matches!(&chosen[..], [Message::MenuAction(m)] if matches!(**m, Message::Open)), "{chosen:?}");
    }

    /// The pointer tells its row by the place the program knows it by.
    #[test]
    fn the_pointer_lights_the_row_it_is_on() {
        use cosmic::iced::{Event, Point, mouse::Event::CursorMoved};
        if !look::nevoa() {
            return;
        }
        let all = rows();
        for row in [3, 6] {
            let at = Point::new(NEW_W / 2.0, row_top(&all, row) + ROW_H / 2.0);
            let told = sent_by(&[(Event::Mouse(CursorMoved { position: at }), at)], |h| Message::MenuHover(crate::menu::Pane::Main, h));
            assert!(matches!(&told[..], [Message::MenuHover(_, Hover::Enter(r, _))] if usize::from(*r) == row), "{row}: {told:?}");
        }
        // The one whose submenu is open is lit already.
        let at = Point::new(NEW_W / 2.0, row_top(&all, 5) + ROW_H / 2.0);
        assert!(sent_by(&[(Event::Mouse(CursorMoved { position: at }), at)], |h| Message::MenuHover(crate::menu::Pane::Main, h)).is_empty());
    }

    /// The card is all of its popup: out of its round corners there is
    /// nothing, not even a shadow.
    #[test]
    fn a_menu_s_corners_are_see_through() {
        use cosmic::iced::core::renderer::{Headless, Style};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::{Size, mouse};
        if !look::nevoa() {
            return;
        }
        let accent = Color::from_rgb8(0x00, 0x6E, 0xCE);
        for (dark, lit) in [(false, None), (false, Some(5)), (true, None), (true, Some(5))] {
            let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
            let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
            let palette = look::unshadowed(lume_ui::palette::Palette::new(dark, accent, 1.0));
            let menu = new_menu(rows(), palette, NEW_W, lit, None);
            let size = Size::new(NEW_W, menu.height());
            let mut ui = UserInterface::build(menu.view(), size, Cache::default(), &mut renderer);
            let ink = Style { text_color: Color::BLACK, ..Default::default() };
            ui.draw(&mut renderer, &cosmic::theme::active(), &ink, mouse::Cursor::Unavailable);
            let (w, h) = (size.width as u32, size.height as u32);
            let shot = Headless::screenshot(&mut renderer, Size::new(w, h), 1.0, Color::TRANSPARENT);
            let alpha = |x: u32, y: u32| shot[((y * w + x) * 4 + 3) as usize];
            for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
                assert_eq!(alpha(x, y), 0, "dark {dark}, lit {lit:?}, at {x}, {y}");
            }
            assert_eq!(alpha(w / 2, h / 2), 255, "dark {dark}: the card");
        }
    }

    #[test]
    fn what_a_row_sends_is_the_same_in_both_looks() {
        assert!(matches!(chosen(Message::Open), Message::MenuAction(m) if matches!(*m, Message::Open)));
        assert!(matches!(chosen(Message::MenuStay(Box::new(Message::ToggleHidden))), Message::ToggleHidden));
    }
}
