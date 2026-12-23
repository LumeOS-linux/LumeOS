// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Launchpad has of its own in the look `nevoa`: which parts of the
//! screen are drawn another way in it, and where each colour of [`Look`]
//! comes from. Every value is a token's or a component's.

use cosmic::Element;
use cosmic::iced::{Alignment, Color, Shadow};
use cosmic::widget::{self, container, mouse_area, svg};
use lume_shell_core::launchpad::LaunchpadSortMode;
use lume_ui::palette::Palette;
use lume_ui::shell::{button, field, segmented};
use lume_ui::text::Style;
use lume_ui::tokens;

use crate::pager::{ChevronPaint, DotsPaint};
use crate::stage::{Plate, VeilPaint};
use crate::{ICON_CLOSE, ICON_SEARCH, Look, Message, SEARCH_INPUT_ID, SortLabelExt, tinted};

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
        folder_tile_bg: p.plate,
        folder_tile_edge: Color::TRANSPARENT,
        folder_modal_bg: p.card.bg,
        folder_modal_edge: p.card.edge,
        menu_bg: p.card.bg,
        menu_edge: p.card.edge,
        menu_plate: c.hover,
        menu_divider: p.separator,
        modal_shadow: p.card.shadow,
        danger: p.danger,
        ..base
    }
}

/// The veil is a sheet as the others, the same from top to bottom.
pub fn veil(p: &Palette, is_glass: bool) -> VeilPaint {
    let sheet = if is_glass { p.card.bg } else { Color { a: 1.0, ..p.card.bg } };
    VeilPaint { top: sheet, middle: sheet, bottom: sheet }
}

/// Room for the icon and a label of one line, centered: a second line goes
/// under it, and the icons of a row stay level.
pub fn label_line() -> f32 {
    Style::Callout.line_height()
}

pub fn tile_radius() -> f32 {
    tokens::now().card.radius
}

/// A closed folder's plate casts what a control does.
pub fn folder_plate(look: Look, plate: Plate) -> Plate {
    let t = &tokens::now().control;
    let shadow = Shadow { color: look.icon_shadow, offset: [0.0, t.shadow_y].into(), blur_radius: t.shadow_blur };
    Plate { shadow, ..plate }
}

pub fn dots(p: &Palette) -> DotsPaint {
    DotsPaint { rest: p.control.ink_3, current: p.fg, capsule: None }
}

/// The arrows are the large buttons, only an icon wide.
pub fn chevron(p: &Palette) -> ChevronPaint {
    let set = tokens::now();
    let (look, m) = (button::Look::new(button::Kind::Neutral, p), button::Size::Large.measures(set));
    let shadow = |y: f32, blur: f32, color: Color| Shadow { color, offset: [0.0, y].into(), blur_radius: blur };
    let t = &set.control;
    ChevronPaint {
        side: m.height,
        radius: m.radius,
        glyph: GLYPH,
        rest: look.rest,
        hover: look.hover,
        pressed: look.pressed,
        ink: look.ink,
        shadows: [shadow(t.shadow_y, t.shadow_blur, p.control.shadow), shadow(t.contact_y, t.contact_blur, p.control.contact)],
        faint: None,
    }
}

/// The search field, how the apps are sorted, and those that are hidden.
pub fn top_bar<'a>(
    query: &'a str,
    submit: Message,
    width: f32,
    sort: LaunchpadSortMode,
    hidden: usize,
    p: Palette,
) -> Vec<Element<'a, Message>> {
    let glyph = |icon: &svg::Handle, side: f32| svg(icon.clone()).width(side).height(side).class(tinted(p.fg_subtle));
    let mut input = widget::text_input::text_input("Search", query)
        .id(SEARCH_INPUT_ID.clone())
        .on_input(Message::SearchInput)
        .on_submit(move |_| submit.clone())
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
