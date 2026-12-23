// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Launchpad has of its own in the look `nevoa`: which parts of the
//! screen are drawn another way in it, and where each colour of [`Look`]
//! comes from. Every value is a token's or a component's.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{column, row};
use cosmic::iced::{Alignment, Color, Length, Shadow};
use cosmic::widget::{self, container, mouse_area, svg};
use lume_shell_core::launchpad::LaunchpadSortMode;
use lume_ui::palette::{FrameColors, Palette, Place, atop, popup_alpha};
use lume_ui::shell::{button, dialog, field, menu, segmented, sheet};
use lume_ui::text::{self, Style};
use lume_ui::tokens;

use crate::folder::CardGlass;

use crate::pager::{ChevronPaint, DotsPaint};
use crate::stage::{Plate, VeilPaint};
use crate::{ContextMenu, ICON_CLOSE, ICON_SEARCH, Look, MENU_W, Message, SEARCH_INPUT_ID, SortLabelExt, tinted};

/// The one place that asks.
pub fn is_on() -> bool {
    tokens::now().nevoa()
}

/// The glyphs of the field and of the arrows.
const GLYPH: f32 = 15.0;

/// `base` in the colours of `p`.
pub fn look(base: Look, p: &Palette) -> Look {
    let c = &p.control;
    Look {
        dark: p.dark,
        accent: p.accent,
        fg: p.fg,
        sub: p.fg_subtle,
        search_bg: c.fill,
        search_edge: c.line,
        pill_bg: c.fill,
        pill_active_bg: c.fill_2,
        pill_edge: Color::TRANSPARENT,
        tile_hover: c.fill,
        tile_selected: c.chosen,
        tile_selected_edge: if p.dark { c.chosen_line } else { Color::TRANSPARENT },
        tile_fallback_bg: c.fill_2,
        icon_shadow: c.shadow,
        folder_tile_bg: if base.is_glass() { p.sheet.card } else { p.sheet.card_solid },
        folder_tile_edge: Color::TRANSPARENT,
        folder_modal_bg: ground(p),
        folder_modal_edge: p.sheet.line,
        menu_bg: ground(p),
        menu_edge: p.sheet.line,
        menu_plate: c.hover,
        menu_divider: p.separator,
        modal_shadow: p.sheet.shadow,
        danger: p.danger,
        ..base
    }
}

/// The veil is a sheet as the others, the same from top to bottom. `glass` is
/// Shell transparency's opacity where there is blur behind: its own, not the
/// one of the cards, which are opaque while the popups' material is off.
pub fn veil(p: &Palette, glass: Option<f32>) -> VeilPaint {
    let gray = tokens::now().popup_glass.gray.get(p.dark) / 255.0;
    let sheet = glass.map_or(p.sheet.solid, |opacity| Color::from_rgba(gray, gray, gray, popup_alpha(opacity, true)));
    VeilPaint { top: sheet, middle: sheet, bottom: sheet }
}

/// Room for the icon and a label of one line, centered: a second line goes
/// under it, and the icons of a row stay level.
pub fn label_line() -> f32 {
    Style::Callout.line_height()
}

pub fn tile_radius() -> f32 {
    tokens::now().sheet.card_radius
}

/// A closed folder casts what a card does.
pub fn folder_plate(plate: Plate) -> Plate {
    let t = &tokens::now().sheet;
    Plate { shadow: cast(t.card_shadow_y, t.card_shadow_blur, plate.shadow.color), ..plate }
}

pub fn dots(p: &Palette) -> DotsPaint {
    DotsPaint { rest: p.control.ink_3, current: p.fg, capsule: None }
}

/// The arrows are the large buttons, only an icon wide.
pub fn chevron(p: &Palette) -> ChevronPaint {
    let set = tokens::now();
    let (look, m) = (button::Look::new(button::Kind::Neutral, p), button::Size::Large.measures(set));
    let t = &set.control;
    ChevronPaint {
        side: m.height,
        radius: m.radius,
        glyph: GLYPH,
        rest: look.rest,
        hover: look.hover,
        pressed: look.pressed,
        ink: look.ink,
        shadows: [cast(t.shadow_y, t.shadow_blur, p.control.shadow), cast(t.contact_y, t.contact_blur, p.control.contact)],
        faint: None,
    }
}

/// The search field, how the apps are sorted, and those that are hidden.
pub fn top_bar<'a>(
    query: &'a str,
    width: f32,
    sort: LaunchpadSortMode,
    hidden: usize,
    p: Palette,
) -> Vec<Element<'a, Message>> {
    let glyph = |icon: &svg::Handle, side: f32| svg(icon.clone()).width(side).height(side).class(tinted(p.fg_subtle));
    let mut input = widget::text_input::text_input("Search", query)
        .id(SEARCH_INPUT_ID.clone())
        .on_input(Message::SearchInput)
        .on_submit(|_| Message::ActivateChosen)
        .width(width)
        .leading_icon(container(glyph(&ICON_SEARCH, GLYPH)).padding([0.0, 7.0, 0.0, 0.0]).align_y(Alignment::Center).into());
    if !query.is_empty() {
        let clear = container(glyph(&ICON_CLOSE, 9.0)).center_x(18.0).center_y(18.0);
        input = input.trailing_icon(
            mouse_area(clear).interaction(cosmic::iced::mouse::Interaction::Pointer).on_press(Message::ClearSearch).into(),
        );
    }
    let mut bar: Vec<Element<'a, Message>> = vec![mouse_area(field::field(input, false, p)).on_press(Message::Nop).into()];
    if query.trim().is_empty() {
        let modes = LaunchpadSortMode::ALL.into_iter().map(|mode| (mode.as_label().into(), mode == sort, Message::SetSort(mode)));
        bar.push(mouse_area(segmented::segmented(modes.collect(), p).view()).on_press(Message::Nop).into());
        if hidden > 0 {
            bar.push(button::button(format!("Hidden ({hidden})"), p).on_press(Message::ToggleHiddenSheet).view());
        }
    }
    bar
}

/// What a card is made of on `p`: glass behind it, or solid.
fn ground(p: &Palette) -> Color {
    if p.place == Place::Solid { p.sheet.solid } else { p.card.bg }
}

fn cast(y: f32, blur: f32, color: Color) -> Shadow {
    Shadow { color, offset: [0.0, y].into(), blur_radius: blur }
}

/// The look of the open folder on `p`, and its frame: the line and the two
/// shadows of every sheet.
pub fn cards(base: Look, p: &Palette) -> (Look, CardGlass) {
    let (t, bg) = (&tokens::now().sheet, ground(p));
    let frame = FrameColors { outer: atop(p.sheet.line, bg), inner: bg };
    let contact = [cast(t.shadow_y, t.shadow_blur, p.sheet.shadow), cast(t.contact_y, t.contact_blur, p.sheet.contact)];
    (look(base, p), CardGlass { frame, contact })
}

/// The menu of an app or of a folder.
pub fn menu<'a>(of: &'a ContextMenu, p: Palette) -> menu::Menu<'a, Message> {
    let mut lines = Vec::with_capacity(of.entries.len() + 2);
    for entry in &of.entries {
        if entry.separator_before {
            lines.push(menu::separator());
        }
        let item = menu::item(entry.label.as_str(), Message::RunContextAction(entry.action.clone()));
        lines.push(if entry.danger { item.closes() } else { item }.into());
    }
    menu::menu(lines, p).width(MENU_W)
}

/// A folder's name while it is being typed.
pub fn name_field<'a>(input: widget::TextInput<'a, Message>, width: f32, p: Palette) -> Element<'a, Message> {
    use cosmic::widget::text_input::{Appearance, StyleSheet};
    let of = |was: fn(&cosmic::Theme, &cosmic::theme::TextInput) -> Appearance| -> Box<dyn Fn(&cosmic::Theme) -> Appearance> {
        Box::new(move |theme| selected(was(theme, &cosmic::theme::TextInput::Inline), &p))
    };
    let input = input.style(cosmic::theme::TextInput::Custom {
        active: of(StyleSheet::active),
        error: of(StyleSheet::error),
        hovered: of(StyleSheet::hovered),
        focused: of(StyleSheet::focused),
        disabled: of(StyleSheet::disabled),
    });
    container(field::well(input, field::WellState::Focused, p)).width(width).into()
}

/// `look` with what is selected as in every other field.
fn selected(look: cosmic::widget::text_input::Appearance, p: &Palette) -> cosmic::widget::text_input::Appearance {
    cosmic::widget::text_input::Appearance { selected_text_color: p.control.on_accent, selected_fill: p.accent, ..look }
}

/// `content` in the middle of the screen, dimmed; a press outside sends `close`.
fn over_all<'a>(content: Element<'a, Message>, width: f32, close: Message, p: Palette) -> Element<'a, Message> {
    let card = sheet::sheet(p, |_| content).padding(tokens::now().dialog.pad).width(width);
    dialog::scrim(mouse_area(card.view()).on_press(Message::Nop), Some(close), p)
}

/// What App Info says of an app.
pub struct Info<'a> {
    pub icon: Element<'a, Message>,
    pub name: &'a str,
    pub sub: &'a str,
    pub lines: [(&'static str, String); 4],
    /// Its `.desktop`, when it has one.
    pub file: Option<String>,
}

pub fn app_info<'a>(info: Info<'a>, p: Palette) -> Element<'a, Message> {
    let color = |c: Color| cosmic::style::Text::Color(c);
    let mut names = column![text::emphasized(info.name, Style::Title2).class(color(p.fg))].spacing(4);
    if !info.sub.is_empty() {
        names = names.push(text::callout(info.sub).class(color(p.fg_subtle)));
    }
    let mut all = column![row![info.icon, names].spacing(16).align_y(Alignment::Center)].spacing(14);
    for (name, value) in info.lines {
        let value = text::callout(value).class(color(p.fg)).wrapping(Wrapping::WordOrGlyph).width(Length::Fill);
        all = all.push(row![text::callout(name).class(color(p.fg_subtle)).width(104.0), value].spacing(10));
    }
    let mut foot = row![].spacing(8).align_y(Alignment::Center);
    if let Some(file) = info.file {
        foot = foot
            .push(button::button("Copy .desktop Path", p).on_press(Message::CopyText(file.clone())).view())
            .push(button::button("Show File", p).on_press(Message::RevealDesktopFile(file)).view());
    }
    let done = button::button("Done", p).kind(button::Kind::Primary).strong().on_press(Message::CloseAppInfo).view();
    all = all.push(foot.push(widget::Space::new().width(Length::Fill)).push(done));
    over_all(all.into(), 460.0, Message::CloseAppInfo, p)
}

/// The apps that are hidden: the icon, the name and the id of each.
pub fn hidden<'a>(apps: Vec<(Element<'a, Message>, &'a str, String)>, p: Palette) -> Element<'a, Message> {
    let ink = cosmic::style::Text::Color(p.fg);
    let rows = apps.into_iter().map(|(icon, name, id)| {
        let name = text::body(name).class(ink).wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
        let restore = button::button("Restore", p).size(button::Size::Small).on_press(Message::UnhideApp(id)).view();
        row![icon, name.width(Length::Fill), restore].spacing(10).align_y(Alignment::Center).into()
    });
    let title = text::emphasized("Hidden Applications", Style::Title3).class(ink);
    let all = column![title, cosmic::iced::widget::Column::with_children(rows).spacing(8)].spacing(14);
    over_all(all.into(), 380.0, Message::ToggleHiddenSheet, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_veil_stays_clear_while_the_cards_are_opaque() {
        for dark in [true, false] {
            let mut p = Palette::new_with_blur(dark, Color::BLACK, 0.92, true);
            p.card.bg.a = 1.0;
            assert!((veil(&p, Some(0.92)).top.a - 0.92).abs() < 1e-6);
            assert_eq!(veil(&p, None).top, p.sheet.solid);
        }
    }

    /// The theme's own is black on the dark one's accent: 4.12 to 1 there.
    #[test]
    fn the_name_reads_while_it_is_selected() {
        use cosmic::widget::text_input::StyleSheet;
        for dark in [true, false] {
            let p = Palette::new_with_blur(dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 0.92, true);
            let theme = if dark { cosmic::Theme::dark() } else { cosmic::Theme::light() };
            let of = selected(theme.focused(&cosmic::theme::TextInput::Inline), &p);
            assert_eq!(of.selected_fill, p.accent);
            let reads = lume_ui::palette::contrast(of.selected_text_color, of.selected_fill);
            assert!(reads >= 4.5, "dark {dark}: {reads:.2}");
        }
    }
}
