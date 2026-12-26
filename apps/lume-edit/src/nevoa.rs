// SPDX-License-Identifier: GPL-3.0-only
//! What is around the text in the set `nevoa`: the window's bar, with the
//! document's name over its folder, the tabs in a strip of the page, the
//! sidebar, the find bar's field, the notices, the menus and the footer. Every
//! one is `lume_ui::shell`'s, or drawn with its tokens; which of the two looks
//! a part has is chosen where the part is ([`Look::nevoa`]), and nowhere else.

use std::borrow::Cow;
use std::time::Instant;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding};
use cosmic::widget::{self, container};
use cosmic_text::Edit as _;
use lume_ui::HeaderTab;
use lume_ui::palette::Palette;
use lume_ui::shell::button::{self, Kind as Means, Size, button, icon_button};
use lume_ui::shell::menu::{self, Line, menu};
use lume_ui::shell::{dialog, focus, side, tabs, window};
use lume_ui::sidebar::on_glass;
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::{self, Style};
use lume_ui::tokens;

use crate::context::Edit;
use crate::menu::Toggle;
use crate::popup::Kind;
use crate::view::Look;
use crate::{App, Message, find, recent, sidebar};

/// Into the bar's last control, from its end.
const POPOVER_IN: f32 = 4.0;
/// From the bar to the menu under it.
const MENU_GAP: f32 = 2.0;
/// The room at the sides of the find bar and of a notice.
const SIDE: f32 = 14.0;
pub const FOOTER_H: f32 = 28.0;
const FOOTER_X: f32 = 13.0;
const FOOTER_GAP: f32 = 16.0;
const TABS_H: f32 = 36.0;
/// The find bar's first row to the page's top, a row to the next, the last one
/// to the text.
const FIND_ABOVE: f32 = 3.0;
const FIND_GAP: f32 = 6.0;
const FIND_UNDER: f32 = 7.0;
const FIND_BUTTONS_W: f32 = 172.0;
const MENU_W: f32 = 280.0;
const CONTEXT_W: f32 = 232.0;
const RECENT_W: f32 = 320.0;
const RECENT_LIST_H: f32 = 320.0;
const CLOSE_W: f32 = 440.0;

const EDITED: &str = " — Edited";
/// Between two of the bar's controls, and what parts two groups of them.
const BETWEEN: f32 = 2.0;
const APART: f32 = 10.0;
/// The name is not shorter than this while there is something to leave out,
/// and the sidebar not narrower while the name is there.
const NAME_LEAST: f32 = 60.0;
const SIDE_LEAST: f32 = 160.0;
/// Over the name and under its folder, at least.
const HEADING_AIR: f32 = 3.0;

/// What of the bar there is room for: what goes from it, in this order, is
/// «Edited», the name down to its least, the files' three, the magnifier, the
/// sidebar down to its least, the name. The window's buttons, the sidebar's and
/// the ⋯ stay.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fit {
    edited: bool,
    files: bool,
    find: bool,
    name: bool,
    /// The most the sidebar takes, open, closed or on its way.
    beside: f32,
}

impl Fit {
    /// In a window `width` wide with a sidebar that wants `beside`, for a
    /// document whose `name` and «Edited» are as wide as they are written.
    fn new(width: f32, beside: f32, name: f32, edited: f32) -> Fit {
        let (t, tool) = (&tokens::now().window, tokens::now().control.height);
        let end = window::title_room().right;
        // The page's side of the bar with no name in it.
        let bare = |tools: f32| t.lead_x + tool + t.lead_gap + end + t.gap + tools + t.gap + window::buttons_w();
        let more = tool;
        let find = more + APART + tool + BETWEEN;
        // The magnifier is by itself there, and parted from them here.
        let files = find + APART + 3.0 * (tool + BETWEEN);
        let least = NAME_LEAST.min(name);
        let fits = |tools: f32, beside: f32| width - beside - bare(tools) >= least;
        let (with_files, with_find) = (fits(files, beside), fits(find, beside));
        // Not back once it went, in the room the three leave.
        let edited = with_files && width - beside - bare(files) >= name + edited;
        // As if it were open: it is on its way out for a while after it closes.
        let left = width - bare(more);
        let most = if left - least >= SIDE_LEAST { left - least } else { left.min(SIDE_LEAST).max(0.0) }.min(sidebar::WIDTH);
        let name = beside <= 0.0 && fits(more, 0.0) || beside > 0.0 && left - least >= SIDE_LEAST;
        Fit { edited, files: with_files, find: with_find, name, beside: most }
    }
}

/// How many of the footer's `labels` there is room for after the position. The
/// last goes first, and whole; the position is there to the end.
fn footer_fits(room: f32, position: f32, labels: [f32; 3]) -> usize {
    let mut left = room - position;
    labels
        .iter()
        .take_while(|wide| {
            left -= FOOTER_GAP + **wide;
            left >= 0.0
        })
        .count()
}

/// Whether the name and its folder are whole on the bar, one over the other: in
/// large letters they are not.
fn two_lines() -> bool {
    Style::Body.line_height() + Style::Subheadline.line_height() + 2.0 * HEADING_AIR <= window::height()
}

/// How tall the find bar is with `rows` rows.
pub fn find_height(rows: u8) -> f32 {
    let rows = f32::from(rows);
    FIND_ABOVE + rows * tokens::now().field.height + (rows - 1.0) * FIND_GAP + FIND_UNDER
}

fn ink(color: Color) -> cosmic::style::Text {
    cosmic::style::Text::Color(color)
}

fn one_line<'a>(content: impl Into<Cow<'a, str>> + 'a, style: Style, bold: bool) -> text::Text<'a> {
    text::styled(content, style, bold).wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
}

/// A line from side to side.
fn rule<'a, M: 'a>(p: &Palette) -> Element<'a, M> {
    let line = p.control.line;
    container(widget::Space::new().width(Length::Fill).height(1))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(line)),
            ..Default::default()
        })))
        .into()
}

/// A control with nothing under it until the pointer is there, or until it is
/// on: the bar's, and the options at a field's end. Called `name`.
fn flat<'a, M: Clone + 'static>(
    content: Element<'a, M>,
    name: &'static str,
    (width, height): (f32, f32),
    on: bool,
    press: M,
    p: &Palette,
) -> focus::Named<'a, M> {
    let (set, p) = (tokens::now(), *p);
    let (c, look) = (p.control, button::Look::new(Means::Chosen, &p));
    let rest = on.then_some(look.rest[0]);
    let (hover, pressed) = if on { (look.hover[0], look.pressed[0]) } else { (c.fill, c.pressed) };
    let (over, sign) = if on { (look.ink, look.icon) } else { (p.fg, p.fg) };
    let style = move |veil: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(Background::Color);
        s.border_radius = set.control.radius_small.into();
        s.text_color = Some(over);
        s.icon_color = Some(sign);
        s
    };
    let button = widget::button::custom(container(content).center_x(Length::Fill).center_y(Length::Fill))
        .width(width)
        .height(height)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(Some(hover))),
            pressed: Box::new(move |_, _| style(Some(pressed))),
        })
        .on_press(press);
    focus::named(button, name, set.control.radius_small, &p)
}

/// A symbol for [`flat`]: it is a letter of a font, and is not to be read as
/// words are: in the accent while it is `on`.
pub fn sign<'a, M: 'a>(symbol: text::Text<'a>, on: bool, p: &Palette) -> Element<'a, M> {
    if on { symbol.class(ink(button::Look::new(Means::Chosen, p).icon)).into() } else { symbol.into() }
}

/// One of the bar's, its sign as heavy as Files' are there.
fn tool<'a>(icon: Symbol, name: &'static str, size: f32, on: bool, press: Message, p: &Palette) -> Element<'a, Message> {
    let side = tokens::now().control.height;
    flat(sign(symbol(icon, size, Style::Body.weight()), on, p), name, (side, window::tool_h()), on, press, p).in_bar().into()
}

/// A chevron for a button, which takes no character for its icon.
fn chevron(left: bool) -> widget::icon::Handle {
    const LEFT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" d="M10 3.2L5.2 8l4.8 4.8"/></svg>"##;
    const RIGHT: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" d="M6 3.2L10.8 8 6 12.8"/></svg>"##;
    let mut icon = widget::icon::from_svg_bytes(if left { LEFT } else { RIGHT });
    icon.symbolic = true;
    icon
}

impl App {
    /// The window: its bar from side to side, under it the sidebar and the
    /// page, with `page`'s parts one under the other.
    pub(crate) fn nevoa_window<'a>(&'a self, page: Vec<Element<'a, Message>>, look: &Look, p: &Palette, now: Instant) -> Element<'a, Message> {
        let fit = self.fit(now);
        let (beside, focused) = (self.sidebar.width(now).min(fit.beside), self.active_window());
        // With the frame that draws them, and before they are made.
        if let Some(id) = self.core.main_window_id() {
            if beside > 0.0 {
                lume_ui::sidebar::declare(id, beside, focused);
            } else {
                lume_ui::sidebar::declare_bar(id, focused);
            }
        }
        let page = window::page(widget::column::with_children(page), beside > 0.0, p);
        let under = widget::row::with_children(vec![self.sidebar.view(self.doc().path(), look, now, fit.beside), page]);
        let bar = self.nevoa_bar(p, fit);
        // Nothing under them all: it would cover the glass.
        let ink = p.fg;
        container(widget::column::with_children(vec![bar, under.height(Length::Fill).into()]))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                text_color: Some(ink),
                icon_color: Some(ink),
                ..Default::default()
            })))
            .into()
    }

    /// What of the bar the window has room for.
    fn fit(&self, now: Instant) -> Fit {
        let doc = self.doc();
        let edited = if doc.dirty { text::width(EDITED, Style::Body.font(), Style::Body.size()) } else { 0.0 };
        let name = text::width(&doc.title, Style::Body.font_emphasized(), Style::Body.size());
        Fit::new(if self.window_width > 0.0 { self.window_width } else { f32::INFINITY }, self.sidebar.wanted(now), name, edited)
    }

    fn nevoa_bar(&self, p: &Palette, fit: Fit) -> Element<'_, Message> {
        let doc = self.doc();
        // All of it is over the page, with the sidebar open or not.
        let solid = *p;
        let of_name = if self.active_window() { p.fg } else { p.fg_subtle };
        let mut name = widget::row::with_capacity(2).push(one_line(&doc.title, Style::Body, true).class(ink(of_name)));
        if doc.dirty && fit.edited {
            name = name.push(one_line(EDITED, Style::Body, false).class(ink(p.fg_subtle)));
        }
        let mut heading = widget::column::with_capacity(2).push(name);
        if !doc.folder.is_empty() && two_lines() {
            heading = heading.push(one_line(&doc.folder, Style::Subheadline, false).class(ink(p.fg_subtle)));
        }
        let toggle = tool(sym::SIDEBAR_LEFT, "Sidebar", 16.0, false, Message::Sidebar(sidebar::Message::Toggle), p);
        let apart = |tool: Element<'static, Message>| container(tool).padding(Padding { left: APART, ..Padding::ZERO }).into();
        let menu = self.menu || self.popup_is(|k| *k == Kind::Main);
        let mut tools: Vec<Element<'_, Message>> = Vec::with_capacity(5);
        if fit.files {
            tools.push(tool(sym::PLUS, "New Tab", 14.0, false, Message::NewTab, p));
            tools.push(tool(sym::FOLDER, "Open", 16.0, self.recent.is_open(), Message::Recent(recent::Message::Toggle), p));
            tools.push(tool(sym::SQUARE_AND_ARROW_DOWN, "Save", 16.0, false, Message::Save, p));
        }
        if fit.find {
            let find = tool(sym::MAGNIFYINGGLASS, "Find", 14.5, self.find.is_find_open(), Message::FindToggle, p);
            tools.push(if tools.is_empty() { find } else { apart(find) });
        }
        let more = tool(sym::ELLIPSIS, "More", 16.0, menu, Message::MenuToggle, p);
        tools.push(if tools.is_empty() { more } else { apart(more) });
        let tools = widget::row::with_children(tools).spacing(BETWEEN);
        let bar = window::bar(lume_ui::lights::State { active: self.active_window(), ..self.lights }, solid, |event| match event {
            window::Event::Lights(event) => Message::Lights(event),
            window::Event::Menu => Message::WindowMenu,
            window::Event::Drag => Message::Drag,
            window::Event::Zoom => Message::ToggleMaximize,
        })
        .maximized(self.core.window.is_maximized);
        let heading: Element<'_, Message> = if fit.name { heading.into() } else { widget::Space::new().into() };
        named(bar, self.sidebar.head(self.active_window(), p, fit.beside), toggle, heading).end(tools).view()
    }

    pub(crate) fn nevoa_tabs(&self, p: &Palette, now: Instant) -> Element<'_, Message> {
        let set = &tokens::now().tab;
        let items = self.docs.iter().enumerate().map(|(i, doc)| HeaderTab {
            label: &doc.title,
            active: i == self.active,
            glow: self.tab_motion.name(i, now),
            on_select: Message::TabActivate(i),
            on_close: Message::TabClose(i),
        });
        let dirty: Vec<bool> = self.docs.iter().map(|doc| doc.dirty).collect();
        let dot = p.control.ink_3;
        let strip = tabs::tabs(items.collect(), self.tab_motion.edges(now), *p).shared().focused(self.active_window()).wrap(move |i, tab| {
            // At its left end, what is not saved.
            let mark: Element<'_, Message> = if dirty.get(i) == Some(&true) { dotted(dot) } else { widget::Space::new().into() };
            let mark = container(mark).center_y(set.height).padding(Padding { left: set.pad_x, ..Padding::ZERO });
            cosmic::iced::widget::Stack::with_children(vec![tab, mark.into()]).width(Length::Fill).into()
        });
        let strip = container(strip).center_y(TABS_H - 1.0).padding([0.0, 6.0]);
        widget::column::with_children(vec![strip.into(), rule(p)]).into()
    }

    pub(crate) fn nevoa_footer<'a>(&'a self, position: Element<'a, Message>, p: &Palette, now: Instant) -> Element<'a, Message> {
        let doc = self.doc();
        let labels = [doc.language.as_str(), "UTF-8", doc.line_ending];
        let wide = |s: &str| text::width(s, Style::Subheadline.font(), Style::Subheadline.size());
        // The position is written as the window is drawn: room for any there is.
        let last = doc.tab.editor.lock().unwrap().with_buffer(|buffer| buffer.lines.len());
        let beside = self.sidebar.wanted(now).min(self.fit(now).beside);
        let room = if self.window_width > 0.0 { self.window_width - beside - 2.0 * FOOTER_X } else { f32::INFINITY };
        let shown = footer_fits(room, wide(&format!("Ln {last}, Col 999")), labels.map(wide));
        let part = |label| Element::from(one_line(label, Style::Subheadline, false).class(ink(p.fg_subtle)));
        let row = widget::row::with_capacity(4)
            .push(position)
            .extend(labels.into_iter().take(shown).map(part))
            .spacing(FOOTER_GAP)
            .align_y(Alignment::Center);
        let row = container(row).center_y(FOOTER_H - 1.0).padding([0.0, FOOTER_X]);
        widget::column::with_children(vec![rule(p), row.into()]).into()
    }

    /// The bar's ⋯ menu, for the window or for a popup of its own.
    pub(crate) fn nevoa_menu(&self, p: Palette) -> menu::Menu<'_, Message> {
        let (numbers, line) = self.shows();
        let item = |label: &'static str, key: &'static str, message: Message| -> Line<'_, Message> {
            menu::item(label, Message::FromMenu(Box::new(message))).key(key).into()
        };
        let check = |label: &'static str, on: bool, toggle: Toggle| -> Line<'_, Message> {
            menu::item(label, Message::Toggle(toggle)).checked(on).into()
        };
        let height = tokens::now().stepper.height;
        let zoom = container(self.nevoa_zoom(&p)).padding([4.0, 5.0, 0.0, 5.0]);
        // What the bar has no room for is here.
        let fit = self.fit(Instant::now());
        let mut lines = vec![menu::separator(), item("New Tab", "Ctrl+T", Message::NewTab), item("Open…", "Ctrl+O", Message::OpenDialog)];
        if !fit.files {
            lines.push(menu::item("Open Recent…", Message::FromMenu(Box::new(Message::Recent(recent::Message::Toggle)))).into());
            lines.push(item("Save", "Ctrl+S", Message::Save));
        }
        lines.push(item("Save As…", "Ctrl+Shift+S", Message::SaveAsDialog));
        if !fit.find {
            lines.extend([menu::separator(), item("Find", "Ctrl+F", Message::FindToggle)]);
        }
        lines.extend([
            menu::separator(),
            check("Wrap Text", self.config.word_wrap, Toggle::WordWrap),
            check("Show Line Numbers", numbers, Toggle::LineNumbers),
            check("Highlight Current Line", line, Toggle::HighlightLine),
        ]);
        menu(lines, p)
        .above(zoom, height + 8.0)
        .width(MENU_W)
    }

    /// Smaller, how large it is (pressed: as at first), larger.
    fn nevoa_zoom(&self, p: &Palette) -> Element<'_, Message> {
        let set = tokens::now();
        let t = &set.stepper;
        let side = (t.button, t.height);
        let sign = |icon: widget::icon::Handle| Element::from(widget::icon::icon(icon).size(12));
        let percent = text::emphasized(format!("{}%", self.zoom_percent()), Style::Compact).wrapping(Wrapping::None);
        let middle = MENU_W - 2.0 * (set.menu.card_pad + 5.0) - 2.0 * t.button;
        let row = widget::row::with_children(vec![
            flat(sign(lume_ui::icons::remove()), "Zoom Out", side, false, Message::ZoomOut, p).no_tip().inside().into(),
            flat(percent.into(), "Reset Zoom", (middle, t.height), false, Message::ZoomReset, p).no_tip().inside().into(),
            flat(sign(lume_ui::icons::add()), "Zoom In", side, false, Message::ZoomIn, p).no_tip().inside().into(),
        ]);
        let (plate, radius) = (p.control.top, t.radius);
        container(row)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(plate)),
                border: Border { radius: radius.into(), ..Default::default() },
                ..Default::default()
            })))
            .into()
    }

}

/// `card` under the bar's controls, over the window: a press beside it sends
/// `close`, one on it `nop`.
pub fn under_bar<'a>(card: Element<'a, Message>, close: Message, nop: Message) -> Element<'a, Message> {
    let card = widget::mouse_area(card).only_covers().on_press(nop);
    lume_ui::told::called("Close the menu", widget::mouse_area(
        container(card)
            .padding(Padding { top: menu_y(), right: popover_x(), ..Padding::ZERO })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End),
    )
    .on_press(close))
}

/// Where the menu and the list of recent documents end, from the window's
/// right edge: under the bar's own controls, before the window's.
pub fn popover_x() -> f32 {
    window::buttons_w() + POPOVER_IN
}

/// From the window's top to the menu under its bar.
pub fn menu_y() -> f32 {
    window::height() + MENU_GAP
}

pub fn menu_width(kind: Kind) -> f32 {
    match kind {
        Kind::Main => MENU_W,
        Kind::Context { .. } => CONTEXT_W,
    }
}

/// The text's right-click menu.
pub fn context_menu<'a>(has_selection: bool, p: Palette) -> menu::Menu<'a, Message> {
    let item = |label: &'static str, key: &'static str, edit: Edit, enabled: bool| -> Line<'a, Message> {
        menu::item(label, Message::ContextAction(edit)).key(key).enabled(enabled).into()
    };
    menu(
        vec![
            item("Undo", "Ctrl+Z", Edit::Undo, true),
            item("Redo", "Ctrl+Shift+Z", Edit::Redo, true),
            menu::separator(),
            item("Cut", "Ctrl+X", Edit::Cut, has_selection),
            item("Copy", "Ctrl+C", Edit::Copy, has_selection),
            item("Paste", "Ctrl+V", Edit::Paste, true),
            menu::separator(),
            item("Select All", "Ctrl+A", Edit::SelectAll, true),
        ],
        p,
    )
    .width(CONTEXT_W)
}

fn dotted<'a, M: 'a>(color: Color) -> Element<'a, M> {
    const SIZE: f32 = 6.0;
    container(widget::Space::new().width(SIZE).height(SIZE))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: (SIZE / 2.0).into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// What the window has to say of the document, over the text.
pub fn notice<'a, M: Clone + 'static>(what: Cow<'a, str>, buttons: Vec<(&'a str, M)>, p: &Palette) -> Element<'a, M> {
    notice_with(what, buttons.into_iter().map(|(label, press)| button(label, *p).on_press(press)), p)
}

/// See [`crate::chrome::asks_to_lose`].
pub fn asks_to_lose<'a, M: Clone + 'static>(
    what: Cow<'a, str>,
    stay: Option<(widget::Id, M)>,
    elsewhere: Option<M>,
    (label, loses): (&'a str, M),
    p: &Palette,
) -> Element<'a, M> {
    let stay = stay.map(|(id, m)| button("Cancel", *p).id(id).on_press(m));
    let elsewhere = elsewhere.map(|m| button("Save As…", *p).on_press(m));
    let quit = button(label, *p).kind(Means::Danger).on_press(loses);
    notice_with(what, stay.into_iter().chain(elsewhere).chain([quit]), p)
}

fn notice_with<'a, M: Clone + 'static>(what: Cow<'a, str>, buttons: impl Iterator<Item = button::Button<'a, M>>, p: &Palette) -> Element<'a, M> {
    let glyph = symbol(sym::EXCLAMATIONMARK_TRIANGLE, 14.0, Style::Row.weight()).class(ink(p.fg_subtle));
    let said = buttons.fold(dialog::notice(what, *p).icon(glyph), |said, button| said.action(button.size(Size::Small)));
    container(said.view()).padding([6.0, SIDE]).into()
}

/// Asked before a tab with changes closes, over the window dimmed.
pub fn close_dialog<'a, M: Clone + 'static>(body: String, [cancel, discard, save]: [M; 3], p: &Palette) -> Element<'a, M> {
    let said = dialog::dialog("Save Changes?", *p)
        .width(CLOSE_W)
        .body(text::body(body).class(ink(p.fg_subtle)))
        .leading(button("Cancel", *p).on_press(cancel))
        .action(button("Discard", *p).kind(Means::Danger).on_press(discard))
        .action(button("Save", *p).kind(Means::Primary).on_press(save));
    dialog::scrim(said, None, *p)
}

/// A row of the find bar: the field, with what is in it, and its buttons.
pub fn find_row<'a>(field: Vec<Element<'a, find::Message>>, buttons: Vec<Element<'a, find::Message>>, first: bool, p: &Palette) -> Element<'a, find::Message> {
    let field = container(boxed(field, p)).width(Length::Fill);
    let buttons = widget::row::with_children(buttons).spacing(8).width(FIND_BUTTONS_W).align_y(Alignment::Center);
    container(widget::row::with_children(vec![field.into(), buttons.into()]).spacing(8).align_y(Alignment::Center))
        .padding(Padding { top: if first { FIND_ABOVE } else { FIND_GAP }, right: SIDE, bottom: 0.0, left: SIDE })
        .into()
}

/// A field with more than its text in it, ringed while that has the keyboard.
fn boxed<'a, M: 'a>(parts: Vec<Element<'a, M>>, p: &Palette) -> Element<'a, M> {
    let t = &tokens::now().field;
    let (fill, line) = (p.control.fill, p.control.line);
    let row = widget::row::with_children(parts).spacing(7).align_y(Alignment::Center);
    let field = container(row).center_y(t.height).width(Length::Fill).padding(Padding { left: t.pad_x, right: 4.0, ..Padding::ZERO }).class(
        cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: t.radius.into(), width: t.edge_w, color: line },
            ..Default::default()
        })),
    );
    crate::chrome::ringed(field, t.radius, t.focus_w, p.accent)
}

/// An option at a field's right end, with its name for a tip.
pub fn option<'a>(content: Element<'a, find::Message>, name: &'static str, on: bool, press: find::Message, p: &Palette) -> Element<'a, find::Message> {
    flat(content, name, (28.0, 22.0), on, press, p).into()
}

pub fn steps<'a>(back: Option<find::Message>, on: Option<find::Message>, p: &Palette) -> Element<'a, find::Message> {
    let step = |left: bool, press| icon_button(chevron(left), if left { "Previous" } else { "Next" }, *p).width(38.0).on_press_maybe(press).view();
    widget::row::with_children(vec![step(true, back), step(false, on)]).spacing(4).into()
}

/// A button of the find bar, sharing the room there is with the others.
pub fn wide_button<'a>(label: &'a str, press: Option<find::Message>, p: &Palette) -> Element<'a, find::Message> {
    button(label, *p).width(Length::Fill).on_press_maybe(press).view()
}

/// The sidebar's list: a title over each part of it, and its places.
pub enum Entry<'a> {
    Title(&'a str),
    /// `folder`: open or not; none for a file.
    Place { label: &'a str, folder: Option<bool>, depth: usize, on: bool, press: sidebar::Message },
}

/// `bar` with `head` over the sidebar, and the page's side of it beginning with
/// the `toggle` and then the document's name.
fn named<'a, M: Clone + 'static>(bar: window::Bar<'a, M>, head: Element<'a, M>, toggle: Element<'a, M>, name: Element<'a, M>) -> window::Bar<'a, M> {
    // The bar's title is of one line: this goes where the tabs would.
    bar.side(head).nav(toggle).tabs(container(name).padding(window::title_room()).width(Length::Fill))
}

/// A title's from the list's edge.
pub const TITLE_IN: f32 = 8.0;

/// A title of the sidebar's, with the palette of what is over it.
pub fn heading<'a>(title: &'a str, p: &Palette) -> text::Text<'a> {
    one_line(title, Style::Subheadline, true).class(ink(p.control.ink_3))
}

pub fn side_list<'a>(entries: Vec<Entry<'a>>, focused: bool, p: &Palette) -> Element<'a, Message> {
    let (solid, p) = (*p, &on_glass(p));
    let glyph = |icon: Symbol, size: f32| symbol(icon, size, Style::Row.weight()).class(ink(p.fg));
    let mut parts: Vec<Element<'a, Message>> = Vec::new();
    let mut places: Vec<side::Item<'a, Message>> = Vec::new();
    let flush = |places: &mut Vec<side::Item<'a, Message>>, parts: &mut Vec<Element<'a, Message>>| {
        if !places.is_empty() {
            parts.push(side::list(std::mem::take(places), solid));
        }
    };
    for entry in entries {
        match entry {
            Entry::Title(title) => {
                flush(&mut places, &mut parts);
                parts.push(container(heading(title, p)).padding([12.0, TITLE_IN, 5.0, TITLE_IN]).into());
            }
            Entry::Place { label, folder, depth, on, press } => {
                let icon: Element<'a, Message> = match folder {
                    Some(open) => {
                        let arrow = glyph(if open { sym::CHEVRON_DOWN } else { sym::CHEVRON_RIGHT }, 9.0);
                        let row = widget::row::with_capacity(2).spacing(7).align_y(Alignment::Center);
                        row.push(container(arrow).center_x(9.0)).push(glyph(sym::FOLDER, 15.0)).into()
                    }
                    None => container(glyph(sym::DOC_TEXT, 15.0)).center_x(15.0).into(),
                };
                let level = u8::try_from(depth).unwrap_or(u8::MAX);
                places.push(side::item(label, Message::Sidebar(press)).icon(icon).level(level).chosen(on).focused(focused));
            }
        }
    }
    flush(&mut places, &mut parts);
    widget::column::with_children(parts).into()
}

/// The list of recent documents: the search, what it finds (`none` when that
/// is nothing), the way to all.
pub fn recent_list<'a>(search: widget::TextInput<'a, Message>, entries: Vec<&'a recent::Entry>, none: &'static str, p: &Palette) -> Element<'a, Message> {
    let set = tokens::now();
    let glass = symbol(sym::MAGNIFYINGGLASS, 14.5, Style::Row.weight()).class(ink(p.fg_subtle));
    let search = container(boxed(vec![glass.into(), search.into()], p)).padding([2.0, 2.0, 6.0, 2.0]);
    let above = search.width(Length::Fill);
    let mut lines: Vec<Line<'a, Message>> = Vec::new();
    if entries.is_empty() {
        lines.push(menu::note(none));
    }
    lines.extend(entries.into_iter().map(|entry| {
        let item = menu::item(entry.name.as_str(), Message::Recent(recent::Message::Open(entry.path.clone())));
        if entry.folder.is_empty() { item.into() } else { item.detail(entry.folder.as_str()).into() }
    }));
    lines.push(menu::separator());
    lines.push(menu::item("Browse Files…", Message::Recent(recent::Message::Browse)).key("Ctrl+O").into());
    menu(lines, *p).above(above, set.field.height + 8.0).scroll(RECENT_LIST_H + 2.0 * set.menu.sep_gap + set.menu.sep_h + set.menu.row_h).width(RECENT_W).view()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_control_of_the_bar_has_8_over_it() {
        if !tokens::now().nevoa() {
            return;
        }
        let p = Palette::new(true, Color::WHITE, 1.0);
        for tool in [tool(sym::PLUS, "New Tab", 14.0, false, Message::NewTab, &p), tool(sym::ELLIPSIS, "More", 16.0, true, Message::MenuToggle, &p)] {
            let tall = window::size_of(tool).height;
            assert!(tall > 0.0 && (window::height() - tall) / 2.0 >= 8.0, "{tall}");
        }
    }

    /// Told to close, what it may be as wide as is what it was.
    #[test]
    fn the_sidebar_slides_out_in_any_window() {
        if !tokens::now().nevoa() {
            return;
        }
        for width in [360.0, 520.0, 1000.0] {
            let [closed, open] = [0.0, sidebar::WIDTH].map(|beside| Fit::new(width, beside, 300.0, 60.0).beside);
            assert_eq!(closed, open, "{width}");
            assert!(open > 100.0 && (width < 1000.0 || open == sidebar::WIDTH), "{width}: {open}");
        }
    }

    #[test]
    fn what_has_no_room_leaves_the_footer_from_its_end() {
        let labels = [60.0, 35.0, 12.0];
        let whole = 90.0 + 60.0 + 35.0 + 12.0 + 3.0 * FOOTER_GAP;
        assert_eq!(footer_fits(f32::INFINITY, 90.0, labels), 3);
        assert_eq!(footer_fits(whole, 90.0, labels), 3);
        assert_eq!(footer_fits(whole - 1.0, 90.0, labels), 2);
        assert_eq!(footer_fits(whole - 12.0 - FOOTER_GAP - 1.0, 90.0, labels), 1);
        assert_eq!(footer_fits(90.0 + FOOTER_GAP + 59.0, 90.0, labels), 0);
        // A narrow last one is not let in where the one before it is not.
        assert_eq!(footer_fits(90.0 + FOOTER_GAP + 20.0, 90.0, [60.0, 35.0, 2.0]), 0);
        assert_eq!(footer_fits(0.0, 90.0, labels), 0);
    }

    /// From wide to narrow each thing goes in its turn, and what the bar has is
    /// never wider than the page.
    #[test]
    fn what_has_no_room_leaves_the_bar_in_its_turn() {
        if !tokens::now().nevoa() {
            return;
        }
        let t = &tokens::now().window;
        for (beside, name, edited) in [(0.0, 300.0, 60.0), (sidebar::WIDTH, 300.0, 60.0), (0.0, 35.0, 55.0), (sidebar::WIDTH, 35.0, 55.0)] {
            let mut was: Option<Fit> = None;
            for width in (360..1200).rev() {
                let fit = Fit::new(width as f32, beside, name, edited);
                let what = format!("{width}, beside {beside}, named {name}: {fit:?} after {was:?}");
                let page = width as f32 - fit.beside.min(beside);
                let tools = [(fit.files, 106.0), (fit.find, 42.0)].into_iter().map(|(on, w)| if on { w } else { 0.0 }).sum::<f32>() + 30.0;
                let words = if fit.edited { name + edited } else if fit.name { NAME_LEAST.min(name) } else { 0.0 };
                let taken = t.lead_x + 30.0 + t.lead_gap + 4.0 + t.gap + tools + t.gap + window::buttons_w() + words;
                assert!(taken <= page + 0.01, "{taken} in {page}: {what}");
                assert!((!fit.edited || fit.files) && (!fit.files || fit.find) && (!fit.find || fit.name), "{what}");
                // The sidebar gives way after the magnifier, and the name after it.
                assert!(beside <= 0.0 || !fit.find || fit.beside == sidebar::WIDTH, "{what}");
                assert!(!fit.name || fit.beside >= SIDE_LEAST || beside <= 0.0, "{what}");
                if let Some(was) = was {
                    assert!(was.edited >= fit.edited && was.files >= fit.files && was.find >= fit.find && was.name >= fit.name, "{what}");
                }
                was = Some(fit);
            }
        }
        assert_eq!(Fit::new(f32::INFINITY, sidebar::WIDTH, 300.0, 60.0), Fit { edited: true, files: true, find: true, name: true, beside: sidebar::WIDTH });
    }

    /// One too long is cut, 12 px from what is after it: its room ends there.
    /// The word itself may end sooner, by what of a letter does not fit.
    #[test]
    fn a_long_name_ends_before_the_tools() {
        if !tokens::now().nevoa() {
            return;
        }
        let p = Palette::new(true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0);
        let id = cosmic::iced::window::Id::unique();
        let _alone = DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        lume_ui::sidebar::declare_bar(id, true);
        let long = "a very long name of a document ".repeat(12);
        let ends = |name: Element<'static, ()>, what: &str| {
            let bar = window::bar(lume_ui::lights::State::default(), p, |_| ());
            let toggle = widget::Space::new().width(30).height(30);
            let bar = named(bar, widget::Space::new().into(), toggle.into(), name).end(text::text("End", Style::Body));
            let words = window::words(bar.view(), cosmic::iced::Size::new(700.0, 600.0));
            let at = |what: &str| words.iter().find(|(said, _)| said == what).unwrap_or_else(|| panic!("{what} in {words:?}")).1;
            at("End").x - (at(what).x + at(what).width)
        };
        // At the very end of the room there is.
        let last = container(text::text("N", Style::Body)).align_right(Length::Fill);
        let last = ends(last.into(), "N");
        assert!((last - 12.0).abs() < 0.01, "{last}");
        let cut = ends(one_line(long.clone(), Style::Body, true).into(), &long);
        // Rounded, and short of it by less than a letter.
        assert!((11.9..20.0).contains(&cut), "{cut}");
    }

    /// Held by each test that declares a sidebar, as one does that makes the window.
    pub(crate) static DECLARING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// With the sidebar open or not the toggle is 11 px into the page and the
    /// name 47: the sidebar is counted once.
    #[test]
    fn the_name_is_where_the_page_begins() {
        if !tokens::now().nevoa() {
            return;
        }
        let p = Palette::new(true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0);
        let id = cosmic::iced::window::Id::unique();
        let _alone = DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for beside in [0.0, 90.0, sidebar::WIDTH] {
            lume_ui::sidebar::declare(id, beside, true);
            let side = tokens::now().control.height;
            let toggle = container(text::text("T", Style::Body)).width(side).height(side);
            let head = container(heading("Project", &p)).width(sidebar::WIDTH);
            let bar = window::bar(lume_ui::lights::State::default(), p, |_| ());
            let bar = named(bar, head.into(), toggle.into(), text::text("Name", Style::Body).into());
            let words = window::words(bar.view(), cosmic::iced::Size::new(900.0, 600.0));
            let at = |what: &str| words.iter().find(|(said, _)| said == what).unwrap_or_else(|| panic!("{what} in {words:?}")).1.x;
            assert_eq!((at("T"), at("Name")), (beside + 11.0, beside + 47.0));
            // Closed, there is nothing over it.
            assert!(beside == 0.0 || at("Project") == 0.0, "{words:?}");
        }
        lume_ui::sidebar::declare_bar(id, true);
    }

    /// What the bar's menus are placed by, and the find bar slides to, is what
    /// is drawn: worked out from the tokens, of whichever set.
    #[test]
    fn the_menus_and_the_find_bar_are_as_tall_as_their_rows() {
        let p = Palette::current();
        let (with, without) = (context_menu(true, p).height(), context_menu(false, p).height());
        assert_eq!(with, without);
        assert!(with > 6.0 * tokens::now().menu.row_h);
        assert_eq!(find_height(2) - find_height(1), tokens::now().field.height + FIND_GAP);
    }
}
