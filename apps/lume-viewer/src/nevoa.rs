// SPDX-License-Identifier: GPL-3.0-only
//! The viewer in the new look (the set `nevoa` of the tokens): the window's
//! bar with its buttons at the right end, plain buttons in it, the image on
//! the window's page, and the properties, the menu and the notices in the
//! shell's components. What it does is main.rs's; here is only how it is
//! drawn, and [`on`], the one place that asks which look it is. In `hoje`
//! nothing of this is called.

use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding};
use cosmic::{Element, widget};
use lume_ui::palette::Palette;
use lume_ui::relief::{Relief, relief};
use lume_ui::shell::label::{self, label};
use lume_ui::shell::{button, menu, sheet, window};
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::{self, Style};
use lume_ui::{sidebar, tokens};

use crate::view::{ViewerLook, fill_color, hairline};
use crate::{App, Message, actions, props, stage};

/// Whether this is the look in use.
pub fn on() -> bool {
    tokens::now().nevoa()
}

/// The bar, right over the page.
pub fn bar_h() -> f32 {
    window::height()
}

const RULE: f32 = 1.0;
/// How wide a button of the bar is, and its icon.
const ITEM: f32 = 30.0;
const ICON: f32 = 13.0;
const ZOOM_W: f32 = 50.0;
/// From this width of the window up, the zoom is in the bar.
const ZOOM_FROM: f32 = 560.0;
/// Between the name and the place.
const PLACE_GAP: f32 = 8.0;
/// The menu, no narrower than this; and where, from the window's corner: under
/// its button, or in full screen.
const MENU_W: f32 = 272.0;
const MENU_AT: (f32, f32) = (6.0, 4.0);
const MENU_FULL: f32 = 12.0;
const SMALL: f32 = 24.0;
const CLOSE: f32 = 26.0;

pub fn view(app: &App) -> Element<'_, Message> {
    let p = app.look;
    // With the frame that draws the bar, and before it is made.
    if let Some(id) = app.core.main_window_id() {
        sidebar::declare_bar(id, app.lights.active);
    }
    let mut body = widget::row::with_capacity(3).push(stage_view(app)).height(Length::Fill);
    if !app.fullscreen && app.props.open {
        body = body.push(hairline(p.control.line, Length::Fixed(RULE), Length::Fill)).push(pane(app));
    }
    let body = widget::container(body).width(Length::Fill).height(Length::Fill);
    let whole: Element<'_, Message> = if app.fullscreen {
        body.into()
    } else {
        widget::column::with_children(vec![bar(app), window::page(body, false, &p)]).into()
    };
    // Nothing under the bar: it would cover the glass there.
    let whole = widget::container(whole).width(Length::Fill).height(Length::Fill).class(fill_color(Color::TRANSPARENT, p.fg));
    // Always in it: what is under the menu keeps its state, and the keyboard.
    let mut layers = vec![whole.into()];
    if app.menu_open {
        layers.push(menu_view(app));
    }
    cosmic::iced::widget::Stack::with_children(layers).into()
}

fn framed(event: window::Event) -> Message {
    match event {
        window::Event::Lights(e) => Message::Lights(e),
        window::Event::Menu => Message::WindowMenu,
        window::Event::Drag => Message::Drag,
        window::Event::Zoom => Message::ToggleMaximize,
    }
}

/// What is under a button of the bar at rest, under the pointer and pressed,
/// and its ink. `open`: what it opens is open.
fn faces(open: bool, p: &Palette) -> ([Option<Color>; 3], Color) {
    if open {
        let l = button::Look::new(button::Kind::Chosen, p);
        ([l.rest, l.hover, l.pressed].map(|plate| Some(plate[0])), l.icon)
    } else {
        ([None, Some(p.control.fill), Some(p.control.pressed)], p.fg)
    }
}

/// Flat until the pointer is on it. `open`: what it opens is open. Without a
/// message it is off.
fn plain<'a>(content: Element<'a, Message>, size: (f32, f32), open: bool, message: Option<Message>, p: Palette) -> Element<'a, Message> {
    let set = tokens::now();
    let radius = set.control.radius_small;
    let ([rest, hover, pressed], ink) = faces(open, &p);
    let ink = if message.is_none() { p.off(p.fg, set.control.disabled) } else { ink };
    let style = move |fill: Option<Color>| widget::button::Style {
        background: fill.map(Background::Color),
        border_radius: radius.into(),
        text_color: Some(ink),
        icon_color: Some(ink),
        ..Default::default()
    };
    let content = widget::container(content).center(Length::Fill);
    if message.is_none() {
        // Its press is its own: it must not move the window.
        let off = widget::container(content).width(size.0).height(size.1).class(cosmic::theme::Container::custom(move |_| {
            widget::container::Style { text_color: Some(ink), icon_color: Some(ink), ..Default::default() }
        }));
        return widget::mouse_area(off).on_press(Message::Nop).into();
    }
    widget::button::custom(content)
        .on_press_maybe(message)
        .width(size.0)
        .height(size.1)
        .padding(0)
        .class(cosmic::theme::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .into()
}

/// The image's name, right after the arrows, and its place in the folder after
/// it. Where the two do not fit the place goes, and then the name is cut.
fn title<'a>(name: String, place: Option<String>, ink: Color, p: Palette) -> Element<'a, Message> {
    let place = place.map(|place| {
        let whole = text::width(&name, Style::Body.font_emphasized(), Style::Body.size()).ceil() + PLACE_GAP + place_width(&place);
        (place, whole)
    });
    widget::responsive(move |room| {
        let name = text::emphasized(name.clone(), Style::Body)
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::theme::Text::Color(ink));
        let place = place.clone().filter(|(_, whole)| *whole <= room.width).map(|(place, _)| label(place, label::Kind::Neutral, Palette { fg: p.fg_subtle, ..p }));
        let row = widget::row::with_capacity(2)
            .push(name)
            .push_maybe(place)
            .spacing(PLACE_GAP)
            .align_y(Alignment::Center);
        widget::container(row).width(Length::Fill).height(Length::Fill).align_y(Alignment::Center).into()
    })
    .into()
}

/// The width of the label with `place`.
fn place_width(place: &str) -> f32 {
    let t = &tokens::now().label;
    (text::width(place, Style::Footnote.font(), text::px(t.text)) + 2.0 * t.pad[1]).ceil()
}

fn icon<'a>(of: Symbol, size: f32) -> Element<'a, Message> {
    symbol(of, size, text::WEIGHT_ROW).into()
}

fn bar(app: &App) -> Element<'_, Message> {
    // What is written on the bar, as clear as it is.
    let p = sidebar::on_glass(&app.look);
    let button = |of: Symbol, open: bool, message: Option<Message>| plain(icon(of, ICON), (ITEM, window::tool_h()), open, message, p);
    let (at, total) = (app.nav.index(), app.nav.images().len());
    let has_image = app.viewport.image().is_some();

    let turn = widget::row::with_children(vec![
        button(sym::CHEVRON_LEFT, false, at.is_some_and(|i| i > 0).then_some(Message::Prev)),
        button(sym::CHEVRON_RIGHT, false, at.is_some_and(|i| i + 1 < total).then_some(Message::Next)),
    ])
    .spacing(2);

    let ink = if app.lights.active { p.fg } else { p.fg_subtle };
    let place = at.filter(|_| total > 1).map(|i| format!("{} / {total}", i + 1));

    let mut bar = window::bar(app.lights, app.look, framed)
        .maximized(app.core.window.is_maximized)
        .nav(turn)
        .tabs(widget::container(title(app.title(), place, ink, p)).padding(window::title_room()));
    if shows(app.window.width, ZOOM_FROM) {
        let percent = text::text(format!("{:.0}%", app.percent()), Style::Callout).font(text::tabular(Style::Callout.font()));
        bar = bar.end(widget::row::with_children(vec![
            button(sym::MINUS, false, has_image.then_some(Message::ZoomOut)),
            plain(percent.wrapping(Wrapping::None).into(), (ZOOM_W, window::tool_h()), false, has_image.then_some(Message::ZoomToggle), p),
            button(sym::PLUS, false, has_image.then_some(Message::ZoomIn)),
        ]));
    }
    bar.end(widget::row::with_children(vec![
        button(sym::INFO_CIRCLE, app.props.open, Some(Message::Props(props::Message::Toggle))),
        button(sym::ELLIPSIS, app.menu_open, Some(Message::MenuToggle)),
    ]))
    .view()
}

/// Whether what takes a window `from` this wide is shown (0: not known yet).
fn shows(width: f32, from: f32) -> bool {
    width <= 0.0 || width >= from
}

/// In full screen the image is on black, and what is said there is the dark
/// theme's.
fn on_stage(app: &App) -> Palette {
    let p = app.look;
    if app.fullscreen { Palette::new_with_blur(true, p.accent, 1.0, false) } else { p }
}

fn empty<'a>(title: String, says: &'a str, p: Palette) -> Element<'a, Message> {
    let radius = tokens::now().sheet.card_radius;
    let photo = widget::container(symbol(sym::PHOTO, 26.0, text::WEIGHT_BODY).class(cosmic::theme::Text::Color(p.fg_subtle)))
        .center(56)
        .class(cosmic::theme::Container::custom(move |_| widget::container::Style {
            background: Some(Background::Color(p.control.fill)),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        }));
    let words = widget::column::with_children(vec![
        photo.into(),
        text::emphasized(title, Style::Title3).class(cosmic::theme::Text::Color(p.fg)).align_x(Alignment::Center).into(),
        text::text(says, Style::Callout).class(cosmic::theme::Text::Color(p.fg_subtle)).align_x(Alignment::Center).into(),
    ]);
    widget::container(words.spacing(10).align_x(Alignment::Center)).center(Length::Fill).padding(24).into()
}

fn stage_view(app: &App) -> Element<'_, Message> {
    let p = on_stage(app);
    // The canvas is always there, as in the other look: its bounds are known
    // before the first image arrives.
    let mut layers = vec![stage::view(&app.viewport, &app.canvas_cache).map(Message::Stage)];
    if let Some(says) = &app.error {
        let name = app.current().map(|path| crate::file_name(path)).unwrap_or_default();
        layers.push(empty(format!("Could not open {name}"), says, p));
    } else if app.nav.current().is_none() {
        layers.push(empty("No image open".into(), "Open an image from Files to view it here", p));
    }
    if let Some((says, undo)) = app.actions.notice() {
        let at = widget::container(notice(says, undo, app.look)).width(Length::Fill).height(Length::Fill);
        layers.push(at.align_x(Alignment::Center).align_y(Alignment::End).padding(18).into());
    }
    // Whatever the window lets through, not under an image.
    let ground = Color { a: 1.0, ..if app.fullscreen { ViewerLook::from_palette(&p, true).stage_bg } else { p.window.page } };
    widget::container(cosmic::iced::widget::Stack::with_children(layers).width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(fill_color(ground, p.fg))
        .into()
}

fn notice(says: &str, undo: bool, p: Palette) -> Element<'_, Message> {
    let card = sheet::sheet(p, |p| {
        let mut row = widget::row::with_capacity(3).push(text::text(says, Style::Row)).spacing(10).align_y(Alignment::Center);
        if undo {
            row = row.push(button::button("Undo", p).size(button::Size::Small).on_press(Message::Actions(actions::Message::Undo)));
        }
        row.push(plain(icon(sym::XMARK, 10.5), (SMALL, SMALL), false, Some(Message::Actions(actions::Message::Dismiss)), p))
    })
    .corners(tokens::now().sheet.card_radius)
    .padding(Padding { top: 7.0, right: 8.0, bottom: 7.0, left: 16.0 });
    // A press on it does not reach the image.
    widget::mouse_area(card).on_press(Message::Nop).into()
}

/// From the window's right to the menu's, under its button.
fn menu_right() -> f32 {
    window::buttons_w() + MENU_AT.1
}

/// How wide a menu that asks for `wide` is in a `window` this wide (0: not
/// known yet), and how far from its right side: `right`, or nearer where it
/// would go out at the left.
fn menu_in(window: f32, wide: f32, right: f32) -> (f32, f32) {
    if window <= 0.0 {
        return (wide, right);
    }
    let wide = wide.min(window - 2.0 * MENU_FULL);
    (wide, right.min(window - wide - MENU_FULL))
}

fn menu_view(app: &App) -> Element<'_, Message> {
    let has_image = app.viewport.image().is_some();
    let animated = app.viewport.image().is_some_and(|i| i.frames.len() > 1);
    // As wide as its longest line asks for: the letters may be large.
    let wide = std::cell::Cell::new(MENU_W);
    let item = |label: &'static str, of: Symbol, key: &'static str, message: Message| {
        wide.set(wide.get().max(menu::width_for(label, (!key.is_empty()).then_some(key))));
        let item = menu::item(label, message).icon(icon(of, ICON));
        if key.is_empty() { item } else { item.key(key) }
    };
    let mut lines: Vec<menu::Line<'_, Message>> = Vec::new();
    if has_image && !animated {
        lines.push(item("Rotate Left", sym::ROTATE_LEFT, "Ctrl+Shift+R", Message::Rotate(false)).into());
        lines.push(item("Rotate Right", sym::ROTATE_RIGHT, "Ctrl+R", Message::Rotate(true)).into());
        lines.push(menu::separator());
    }
    if has_image {
        lines.push(item("Copy Image", sym::DOC_ON_DOC, "Ctrl+C", Message::Actions(actions::Message::Copy)).into());
        lines.push(item("Set as Wallpaper", sym::PHOTO_ON_RECTANGLE, "", Message::Actions(actions::Message::SetWallpaper)).into());
        lines.push(item("Move to Trash", sym::TRASH, "Delete", Message::Actions(actions::Message::Trash)).into());
        lines.push(menu::separator());
    }
    let (screen, of) = if app.fullscreen {
        ("Exit Full Screen", sym::ARROW_DOWN_RIGHT_AND_ARROW_UP_LEFT)
    } else {
        ("Full Screen", sym::ARROW_UP_LEFT_AND_ARROW_DOWN_RIGHT)
    };
    lines.push(item(screen, of, "F11", Message::Fullscreen).into());
    lines.push(item("Properties", sym::INFO_CIRCLE, "Alt+Enter", Message::Props(props::Message::Toggle)).into());

    let (top, right) = if app.fullscreen { (MENU_FULL, MENU_FULL) } else { (bar_h() + MENU_AT.0, menu_right()) };
    let (wide, right) = menu_in(app.window.width, wide.get(), right);
    // A press on the card stays there; anywhere else closes the menu.
    let card = widget::mouse_area(menu::menu(lines, app.look).width(wide).keys()).on_press(Message::Nop);
    let at = widget::container(card).padding(Padding { top, right, ..Padding::ZERO }).width(Length::Fill).height(Length::Fill);
    widget::mouse_area(at.align_x(Alignment::End)).on_press(Message::MenuClose).into()
}

fn pane(app: &App) -> Element<'_, Message> {
    let p = app.look;
    let head = widget::row::with_children(vec![
        text::emphasized("Properties", Style::Title3).width(Length::Fill).into(),
        plain(icon(sym::XMARK, 11.0), (CLOSE, CLOSE), false, Some(Message::Props(props::Message::Toggle)), p),
    ])
    .align_y(Alignment::Center);
    let head = widget::container(head).padding(Padding { top: 12.0, right: 14.0, bottom: 8.0, left: 20.0 });
    let dims = app.viewport.image().map(|i| (i.width, i.height));
    let animated = app.viewport.image().is_some_and(|i| i.frames.len() > 1);
    let body: Element<'_, Message> = match app.props.groups(dims, animated) {
        Some(groups) => {
            let groups = groups.into_iter().map(|(title, rows)| group(title, rows, p));
            let groups = widget::column::with_children(groups.collect::<Vec<_>>()).spacing(16);
            let groups = widget::container(groups).padding(Padding { top: 4.0, right: 14.0, bottom: 18.0, left: 14.0 });
            lume_ui::scroll::thin(groups.width(Length::Fill)).class(cosmic::style::iced::Scrollable::Minimal).height(Length::Fill).into()
        }
        None if app.current().is_none() => {
            let says = text::text("No image open", Style::Callout).class(cosmic::theme::Text::Color(p.fg_subtle));
            widget::container(says).padding([4, 20]).height(Length::Fill).into()
        }
        None => widget::Space::new().width(Length::Fill).height(Length::Fill).into(),
    };
    widget::column::with_children(vec![head.into(), body]).width(props::PANE_WIDTH).height(Length::Fill).into()
}

/// What is known of the image, a name and a value to a row.
fn group<'a>(title: &'static str, rows: Vec<(&'static str, String)>, p: Palette) -> Element<'a, Message> {
    let set = tokens::now();
    let of = p.on_card();
    let mut column = widget::column::with_capacity(2 * rows.len());
    for (i, (name, value)) in rows.into_iter().enumerate() {
        if i > 0 {
            column = column.push(hairline(p.control.line, Length::Fill, Length::Fixed(RULE)));
        }
        let words = widget::column::with_children(vec![
            text::subheadline(name).class(cosmic::theme::Text::Color(of.fg_subtle)).into(),
            text::text(value, Style::Callout).wrapping(Wrapping::WordOrGlyph).class(cosmic::theme::Text::Color(of.fg)).into(),
        ]);
        column = column.push(widget::container(words.spacing(2)).padding([8, 14]).width(Length::Fill));
    }
    // In the page: a line, and no shadow.
    let plate = Relief { wire: p.control.line, shadows: Default::default(), ..button::raised(set, &p, [p.sheet.card_solid; 2]) };
    let title = text::emphasized(title, Style::Footnote).class(cosmic::theme::Text::Color(p.fg_subtle));
    widget::column::with_children(vec![
        widget::container(title).padding(set.group.title_pad).into(),
        relief(column, plate, set.group.radius).into(),
    ])
    .spacing(set.group.title_gap)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_of_the_bar_has_8_over_it() {
        if !on() {
            return;
        }
        let p = Palette::new(true, Color::WHITE, 1.0);
        for tool in [plain(icon(sym::PLUS, ICON), (ITEM, window::tool_h()), false, Some(Message::ZoomIn), p), plain(icon(sym::PLUS, ICON), (ITEM, window::tool_h()), false, None, p)] {
            let tall = window::size_of(tool).height;
            assert!(tall > 0.0 && (window::height() - tall) / 2.0 >= 8.0, "{tall}");
        }
    }

    /// A button of what is open is not one of what is closed: at rest, under
    /// the pointer nor pressed; and it is seen on its plate.
    #[test]
    fn what_is_open_is_told_apart() {
        use lume_ui::palette::{SEEN, contrast, over};
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            for accent in [0x006ECE_u32, 0xFF9500, if dark { 0xABB1FF } else { 0x4149BE }] {
                let accent = Color::from_rgb8((accent >> 16) as u8, (accent >> 8) as u8, accent as u8);
                let p = Palette::of(&set, dark, accent, 1.0, false);
                let ((open, on), (closed, off)) = (faces(true, &p), faces(false, &p));
                for (state, (a, b)) in open.into_iter().zip(closed).enumerate() {
                    assert_ne!((a, on), (b, off), "dark {dark} state {state}");
                    assert!(contrast(on, off) > 1.2, "dark {dark} {accent:?}");
                    let plate = a.unwrap();
                    let seen = contrast(on, over(p.window.page, plate, plate.a));
                    assert!(seen >= SEEN, "dark {dark} {accent:?} state {state}: {seen:.2}");
                }
            }
        }
    }

    /// The bar at the window's least width: everything but the title fits,
    /// and the title keeps some room.
    #[test]
    fn the_bar_fits_every_width_down_to_the_least() {
        let t = &lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set.window;
        let fixed = |w: f32| {
            let zoom = if shows(w, ZOOM_FROM) { 2.0 * ITEM + ZOOM_W + t.gap } else { 0.0 };
            t.lead_x + 2.0 * ITEM + 2.0 + t.lead_gap + zoom + 2.0 * ITEM + t.gap + t.title_end + 3.0 * t.button + t.button_end
        };
        for w in [crate::view::MIN_WIDTH, ZOOM_FROM - 1.0, ZOOM_FROM, 1100.0] {
            let name = w - fixed(w);
            assert!(name >= 24.0, "at {w}: {name} for the name");
        }
    }

    /// Where the name and, if it is there, the place are, from the left, in
    /// `room`: (x, width).
    fn laid(name: &str, place: &str, room: f32) -> Vec<(f32, f32)> {
        use cosmic::iced::Size;
        use cosmic::iced::advanced::{layout::Limits, renderer::Headless, widget::Tree};
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer without a screen");
        let p = Palette::new_with_blur(false, Color::BLACK, 1.0, false);
        let mut title = title(name.into(), Some(place.into()), Color::BLACK, p);
        let mut tree = Tree::new(&title);
        let node = title.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(Size::ZERO, Size::new(room, 52.0)));
        // The room, what is as wide, and the row there.
        let wide = &node.children()[0];
        let row = &wide.children()[0];
        let x = wide.bounds().x + row.bounds().x;
        row.children().iter().map(|of| (x + of.bounds().x, of.bounds().width)).collect()
    }

    /// The name begins where the bar gives it room, right after the arrows, as
    /// wide as that is; and the place comes right after it.
    #[test]
    fn the_name_begins_at_the_arrows_and_the_place_follows() {
        for room in [300.0, 600.0, 1400.0] {
            let of = laid("a.png", "3 / 12", room);
            let [name, at] = of[..] else { panic!("{of:?}") };
            assert!(name.0.abs() < 0.5, "in {room}: {name:?}");
            assert!((at.0 - name.0 - name.1 - PLACE_GAP).abs() < 0.5, "in {room}: {name:?} {at:?}");
        }
    }

    /// Short of room the place goes first, whole; only then is the name cut.
    #[test]
    fn the_place_goes_before_the_name_is_cut() {
        let name = "The harbour from the lighthouse.jpg";
        for place in ["3 / 12", "1204 / 13870"] {
            let both = laid(name, place, 900.0);
            assert_eq!(both.len(), 2, "{place}");
            let whole = both[0].1;
            let least = whole.ceil() + PLACE_GAP + place_width(place);
            let mut room = 900.0;
            while room > 60.0 {
                let of = laid(name, place, room);
                assert_eq!(of.len(), if room >= least + 1.0 { 2 } else if room < least - 1.0 { 1 } else { of.len() }, "{place} in {room}");
                let end = of.iter().map(|(x, w)| x + w).fold(0.0, f32::max);
                assert!(end <= room + 0.5, "{place} in {room}: ends at {end}");
                assert!((of[0].1 - whole.min(room)).abs() < 1.5 || room < whole, "{place} in {room}: {} of {whole}", of[0].1);
                room -= 37.0;
            }
        }
    }

    /// The menu is in the window, all of it, as wide as it asks for while there
    /// is room; and under its button unless it would go out.
    #[test]
    fn the_menu_stays_in_the_window() {
        assert_eq!(menu_in(1100.0, MENU_W, menu_right()), (MENU_W, menu_right()));
        assert_eq!(menu_in(0.0, 300.0, menu_right()), (300.0, menu_right()));
        for window in [crate::view::MIN_WIDTH, 420.0, 700.0] {
            for asks in [MENU_W, 330.0, 500.0] {
                let (wide, right) = menu_in(window, asks, menu_right());
                assert!(right >= MENU_FULL && wide + right <= window - MENU_FULL + 0.01, "{asks} in {window}: {wide} {right}");
                assert!(wide == asks || asks > window - 2.0 * MENU_FULL, "{asks} in {window}: {wide}");
            }
        }
    }
}
