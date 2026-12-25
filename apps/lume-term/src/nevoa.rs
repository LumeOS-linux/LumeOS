// SPDX-License-Identifier: GPL-3.0-only
//! What is around the terminal in the set `nevoa`: the window's bar with the
//! tabs or the title, the sessions at its side, the panes' headers, the find
//! bar, the ⋯ menu, the preferences and the status bar. What each of them does
//! is where it always was; here is only how it is drawn, by `lume_ui::shell`
//! or with its tokens, and [`on`], the one place that asks which set it is.
//!
//! The terminal's own text is none of it: its palette, its font, its size and
//! its cursor are the user's.

use std::borrow::Cow;
use std::time::Instant;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Renderer as _, Shell, mouse, renderer};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{self, Alignment, Background, Border, Color, Event, Length, Padding, Rectangle, Size, Vector};
use cosmic::widget::popover::{Position, popover};
use cosmic::widget::{self, container, icon, pane_grid, segmented_button};
use cosmic_term::config::{AppTheme, ColorScheme, ColorSchemeKind};
use cosmic_term::shortcuts::{self, KeyBindAction};
use lume_ui::palette::{Palette, SEEN, atop, contrast, toward};
use lume_ui::shell::button::{Kind, button};
use lume_ui::shell::group::{self, group};
use lume_ui::shell::menu::{self, Line, Menu, menu};
use lume_ui::shell::segmented::segmented;
use lume_ui::shell::select::select;
use lume_ui::shell::slider::tahoe::slider;
use lume_ui::shell::stepper::stepper;
use lume_ui::shell::switch::switch;
use lume_ui::shell::{dialog, field, focus, sheet, side, stop, tabs, window};
use lume_ui::sidebar;
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::{self, Style};
use lume_ui::tokens;

use crate::lume::{self, ChromeMode, CursorKind, icons};
use crate::menu::{MenuItem, Shape};
use crate::palettes::{self, Origin};
use crate::prefs::{self, Draft, Page, PrefsMsg};
use crate::{App, Message, NEW_TAB_TITLE, tab_dnd};

/// Whether this is the set in use.
pub fn on() -> bool {
    tokens::now().nevoa()
}

type Tabs = segmented_button::Model<segmented_button::SingleSelect>;

/// The sessions' side, and the status bar.
const SIDE_W: f32 = 220.0;
/// The word over the sessions, from the window's edge and from the page.
const HEAD_IN: f32 = 17.0;
const STATUS_H: f32 = 28.0;
const TAB_W: f32 = 200.0;
const GHOST_H: f32 = 28.0;
/// A dot before a name.
const DOT: f32 = 6.0;
/// Between two panes, and the least one is: as the grid lays them out.
pub const PANES_GAP: f32 = 1.0;
pub const PANE_MIN: f32 = 50.0;
/// A pane's buttons and their glyphs; the find bar's.
const PANE_BUTTON: f32 = 20.0;
const PANE_GLYPH: f32 = 12.0;
const FIND_BUTTON: f32 = 26.0;
const FIND_GLYPH: f32 = 13.0;
const FIND_W: f32 = 348.0;
/// How thick the bar and the underline cursors are.
const CURSOR_LINE: f32 = 2.0;
/// The ⋯ menu: its width, from the bar to it, and the room its shadow takes
/// at its sides and under it (multiples of 4: see `menu::SURF_TOP`).
pub const MENU_W: f32 = 276.0;
const MENU_GAP: f32 = 4.0;
pub const MENU_PAD_X: f32 = 48.0;
pub const MENU_PAD_B: f32 = 64.0;
/// Its two lines of controls: how far a control is from the rows' edge, the
/// space under each part of the first line, the height of the second.
const MENU_CONTROL_X: f32 = 5.0;
const MENU_LABEL_GAP: f32 = 5.0;
const MENU_THEME_GAP: f32 = 4.0;
const MENU_ZOOM_H: f32 = 34.0;
const MENU_GLYPH: f32 = 13.0;
/// The preferences: the largest they are, and their head.
const PREFS_W: f32 = 680.0;
const PREFS_H: f32 = 760.0;
const PREFS_HEAD: f32 = 52.0;
const PREFS_HEAD_X: f32 = 6.0;
const PREFS_PAD: Padding = Padding { top: 18.0, right: 26.0, bottom: 26.0, left: 28.0 };
/// Between two groups of them, and from the palettes to what is under them.
const PREFS_GAP: f32 = 18.0;
const PALETTES_GAP: f32 = 14.0;
/// A palette's card: its edge, its little screen, its name.
const CARD_PAD: f32 = 8.0;
const SCREEN_H: f32 = 57.0;
const CARD_NAME_H: f32 = 19.0;
const CARD_GAP: f32 = 2.0;
/// The one shown in the palettes' editor, as wide as one of the grid.
const PREVIEW_W: f32 = 202.0;
/// A slider in a row, and the room of its value.
const SLIDER_W: f32 = 148.0;
const VALUE_W: f32 = 42.0;
/// The fonts' list.
const FONTS_W: f32 = 200.0;
const FONTS_H: f32 = 270.0;
const SWATCH: f32 = 24.0;

fn ink(color: Color) -> cosmic::style::Text {
    cosmic::style::Text::Color(color)
}

fn one_line<'a>(words: impl Into<Cow<'a, str>> + 'a, style: Style, strong: bool) -> text::Text<'a> {
    text::styled(words, style, strong).wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
}

fn mono_line<'a>(words: impl Into<Cow<'a, str>> + 'a, style: Style) -> text::Text<'a> {
    text::mono(words, style).wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
}

/// A plain fill, `radius` round.
fn filled<'a>(color: Color, radius: impl Into<iced::border::Radius>) -> cosmic::style::Container<'a> {
    let radius = radius.into();
    cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(Background::Color(color)),
        border: Border { radius, ..Default::default() },
        ..Default::default()
    }))
}

/// A line from side to side.
fn rule<'a, M: 'a>(p: &Palette) -> Element<'a, M> {
    container(widget::Space::new().width(Length::Fill).height(tokens::now().sheet.line_w)).class(filled(p.control.line, 0.0)).into()
}

fn dot<'a, M: 'a>(color: Color) -> Element<'a, M> {
    container(widget::Space::new().width(DOT).height(DOT)).class(filled(color, DOT / 2.0)).into()
}

/// How one of [`flat`] is.
#[derive(Debug, Default, Clone, Copy)]
struct Is {
    /// What it turns on is on.
    on: bool,
    /// Where the program moves the keyboard itself, whether it is on it.
    marked: Option<bool>,
    /// Without its tip, which would be over what it opened.
    quiet: bool,
}

/// What is under a row or a button without a plate of its own: at rest, under
/// the pointer and pressed, as it is `on` or not.
fn plates(on: bool, p: &Palette) -> [Option<Color>; 3] {
    let c = &p.control;
    if on { [Some(c.row_on), Some(c.row_on_hover), Some(c.row_on_pressed)] } else { [None, Some(c.fill), Some(p.row_pressed())] }
}

/// A button with nothing under it until the pointer is there, or until it is
/// on. Every one of the program that is only an icon is made here, with its
/// `name`.
fn flat<'a>(content: impl Into<Element<'a, Message>>, name: &'static str, (width, height): (f32, f32), is: Is, press: Message, p: &Palette) -> Element<'a, Message> {
    let (set, p) = (tokens::now(), *p);
    let over = if is.on { p.mark() } else { p.fg };
    let [rest, hover, pressed] = plates(is.on, &p);
    let style = move |plate: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = plate.map(Background::Color);
        s.border_radius = set.control.radius_small.into();
        s.text_color = Some(over);
        s.icon_color = Some(over);
        s
    };
    let button = widget::button::custom(container(content).center(Length::Fill))
        .width(width)
        .height(height)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .on_press(press);
    let radius = set.control.radius_small;
    let named = focus::named(button, name, radius, &p);
    match is.marked {
        Some(marked) => focus::ring(named.no_tip(), radius, &p).marked(marked).into(),
        None if is.quiet => named.no_tip().into(),
        None => named.into(),
    }
}

fn small<'a>(glyph: icon::Handle, name: &'static str, (side, size): (f32, f32), on: bool, press: Message, p: &Palette) -> Element<'a, Message> {
    flat(icon::icon(glyph).size(size as u16), name, (side, side), Is { on, ..Is::default() }, press, p)
}

fn framed(event: window::Event) -> Message {
    match event {
        window::Event::Lights(event) => Message::Lights(event),
        window::Event::Menu => Message::WindowMenu,
        window::Event::Drag => Message::Drag,
        window::Event::Zoom => Message::ToggleMaximize,
    }
}

/// `mark`, that of what has the keyboard, as near to itself as it is seen on
/// `ground`: a terminal's is its palette's, not the page's.
fn seen_on(mark: Color, ground: Color) -> Color {
    let ground = Color { a: 1.0, ..ground };
    // Toward the end that is farther from it: one of the two reads on any.
    let ends = [true, false].map(|dark| Palette::new(dark, mark, 1.0).fg);
    let end = if contrast(ends[0], ground) >= contrast(ends[1], ground) { ends[0] } else { ends[1] };
    toward(mark, end, &[ground], SEEN)
}

/// The pane in the window's top left corner.
fn first_pane(node: &pane_grid::Node) -> pane_grid::Pane {
    match node {
        pane_grid::Node::Split { a, .. } => first_pane(a),
        pane_grid::Node::Pane(pane) => *pane,
    }
}

/// A line just inside the edge of a pane, over it: the grid draws its header
/// and its terminal over whatever is behind them. Nothing in it is pressed.
struct Outline<'a> {
    node: &'a pane_grid::Node,
    pane: pane_grid::Pane,
    /// The pane has all the room there is.
    whole: bool,
    corner: f32,
    color: Color,
}

impl Outline<'_> {
    /// Where the pane is, in a grid of `size`.
    fn region(&self, size: Size) -> Option<Rectangle> {
        if self.whole {
            return Some(Rectangle::with_size(size));
        }
        self.node.pane_regions(PANES_GAP, PANE_MIN, size).get(&self.pane).copied()
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Outline<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _: &Tree,
        renderer: &mut cosmic::Renderer,
        _: &cosmic::Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        let at = layout.bounds();
        let Some(region) = self.region(at.size()) else { return };
        renderer.fill_quad(
            renderer::Quad {
                bounds: region + Vector::new(at.x, at.y),
                border: Border { width: 1.0, color: self.color, radius: [self.corner, 0.0, 0.0, 0.0].into() },
                snap: true,
                ..Default::default()
            },
            Color::TRANSPARENT,
        );
    }
}

/// For what is over the sessions' side.
fn over_sessions(p: &Palette, focused: bool) -> Palette {
    sidebar::over_glass(p, sidebar::sheet(p, focused))
}

/// What the sessions begin with, on the window's bar.
fn sessions_head<'a, M: 'a>(count: usize, p: &Palette) -> Element<'a, M> {
    let faint = p.control.ink_3;
    widget::row::with_children(vec![
        text::emphasized("SESSIONS", Style::Footnote).class(ink(faint)).width(Length::Fill).into(),
        text::mono(count.to_string(), Style::Footnote).class(ink(faint)).into(),
    ])
    .align_y(Alignment::Center)
    .padding([0.0, HEAD_IN])
    .into()
}

/// `bar` with `head` over the sessions, and the title where the page begins.
fn beside_sessions<'a, M: Clone + 'static>(bar: window::Bar<'a, M>, head: Element<'a, M>, title: String) -> window::Bar<'a, M> {
    bar.side(head).title(title)
}

impl App {
    /// The palette of the window: the shell's, or, with Light or Dark fixed in
    /// the preferences, the same in that one.
    pub(crate) fn window_look(&self) -> Palette {
        let dark = self.color_scheme_kind() == ColorSchemeKind::Dark;
        if dark == self.look.dark {
            return self.look;
        }
        let accent = if self.look.picked { self.look.accent } else { lume_ui::theme::accent(None, dark) };
        Palette::new(dark, accent, self.look.shell)
    }

    fn side(&self) -> bool {
        self.lume.chrome_mode == ChromeMode::Sidebar
    }

    /// How round the page's corner beside the sessions is, inside its line.
    fn corner(&self) -> f32 {
        if self.side() { (tokens::now().window.page_radius - 1.0).max(0.0) } else { 0.0 }
    }

    /// The corner of the terminal in `pane`, or of its header: only the one in
    /// the page's has it.
    pub(crate) fn pane_corner(&self, pane: pane_grid::Pane) -> f32 {
        let grid = &self.pane_model.panes;
        let first = grid.maximized().unwrap_or_else(|| first_pane(grid.layout()));
        if pane == first { self.corner() } else { 0.0 }
    }

    /// Whether the terminal leaves its ground to the page: its own is square.
    pub(crate) fn round_ground(&self) -> bool {
        self.side() && self.pane_model.panes.panes.len() == 1
    }

    /// The window: its bar from side to side; under it the sessions, when they
    /// are at its side, and the page with `panes`. `ground` is the terminal's.
    pub(crate) fn nevoa_window<'a>(&'a self, tabs: &'a Tabs, panes: Element<'a, Message>, ground: Color, now: Instant) -> Element<'a, Message> {
        let (p, beside, focused) = (self.window_look(), self.side(), self.lights.active);
        if let Some(id) = self.core.main_window_id() {
            if beside { sidebar::declare(id, SIDE_W, focused) } else { sidebar::declare_bar(id, focused) }
        }
        let bar = self.nevoa_bar(tabs, &p, now);
        // Between two panes, the line that parts them.
        let ground = if self.pane_model.panes.panes.len() > 1 { atop(p.control.line, p.window.page) } else { Color { a: 1.0, ..ground } };
        let canvas = container(panes).width(Length::Fill).height(Length::Fill).class(filled(ground, [self.corner(), 0.0, 0.0, 0.0]));
        let mut page = widget::column::with_capacity(2).push(canvas);
        if self.lume.show_status_bar {
            page = page.push(self.nevoa_status(&p));
        }
        let page = window::page(page, beside, &p);
        let under: Element<'a, Message> = if beside {
            widget::row::with_children(vec![self.nevoa_sessions(tabs, &p), page]).height(Length::Fill).into()
        } else {
            page
        };
        let ink = p.fg;
        container(widget::column::with_children(vec![bar, under]))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                text_color: Some(ink),
                icon_color: Some(ink),
                ..Default::default()
            })))
            .into()
    }

    fn nevoa_bar<'a>(&'a self, tabs: &'a Tabs, p: &Palette, now: Instant) -> Element<'a, Message> {
        let set = &tokens::now().window;
        let title = if self.title.is_empty() { self.active_location().0 } else { self.title.clone() };
        let bar = window::bar(self.lights, *p, framed).maximized(self.core.window.is_maximized);
        let bar = if self.side() {
            beside_sessions(bar, sessions_head(tabs.iter().count(), &over_sessions(p, self.lights.active)), title)
        } else if self.lume.chrome_mode == ChromeMode::Tabs || tabs.iter().count() > 1 {
            bar.tabs(self.nevoa_tabs(tabs, p, now))
        } else {
            // In the middle of the window: the ⋯ and the three buttons are at its right.
            let title = one_line(title, Style::Subheadline, true).class(ink(if self.lights.active { p.fg } else { p.fg_subtle }));
            let (room, more) = (window::title_room(), tokens::now().control.height);
            bar.tabs(container(title).center_x(Length::Fill).padding(Padding { left: more + window::buttons_w() - set.pad_x + 2.0 * set.gap + room.right, ..room }))
        };
        // Without the focus it fades, as those of the window beside it.
        let look = if self.lights.active { *p } else { Palette { fg: p.fg_subtle, ..*p } };
        let more = window::control(icons::more(), "Terminal Menu", self.menu_active(), look, Message::MenuToggle);
        bar.end(crate::pressed_at_once(more, Message::MenuToggle, self.menu_prewarms())).view()
    }

    fn nevoa_tabs<'a>(&'a self, tabs: &'a Tabs, p: &Palette, now: Instant) -> Element<'a, Message> {
        let (items, edges) = self.tab_items(tabs, now);
        let names: Vec<_> = tabs.iter().map(|tab| (tab, tabs.text(tab).unwrap_or(NEW_TAB_TITLE).to_string())).collect();
        let (pane, look) = (self.pane_model.focused(), tab_dnd::Look::Nevoa(*p));
        let lit = self.tab_drop.is_some().then(|| p.mark());
        let ink = if self.lights.active { p.fg } else { p.fg_subtle };
        let side = tokens::now().tab.track_h;
        let add = small(icons::add(), "New Tab", (side, FIND_GLYPH), false, Message::TabNew, &Palette { fg: ink, ..*p });
        // What `window::bar` has before the tabs, and after them with the ⋯.
        let w = &tokens::now().window;
        let aside = [w.pad_x, window::buttons_w() + tokens::now().control.height + 2.0 * w.gap];
        let strip = tabs::tabs(items, edges, *p).track(add, aside, lit).focused(self.lights.active).wrap(move |i, tab| match names.get(i) {
            Some((entity, name)) => tab_dnd::drop_zone(tab_dnd::drag_source(tab, pane, *entity, i, name.clone(), look), 1000 + i as u64, i),
            None => tab,
        });
        strip.into()
    }

    /// The sessions at the window's side, on the bar's own sheet.
    fn nevoa_sessions<'a>(&'a self, tabs: &'a Tabs, p: &Palette) -> Element<'a, Message> {
        let (set, active, focused) = (tokens::now(), tabs.active(), self.lights.active);
        let count = tabs.iter().count();
        let over = sidebar::on_glass(p);
        let pane = self.pane_model.focused();
        let items = tabs.iter().enumerate().map(|(i, tab)| {
            let name = tabs.text(tab).unwrap_or(NEW_TAB_TITLE);
            let folder = self.tab_cwds.get(&tab).map_or_else(|| "~".to_string(), |folder| lume::shorten_home(folder));
            let item = side::item(name, Message::TabActivate(tab))
                .icon(dot(if tab == active { over.success } else { over.mark() }))
                .under(folder)
                .chosen(tab == active)
                .focused(focused)
                .drop(self.tab_drop == Some(i));
            let item = if count > 1 || self.pane_model.panes.panes.len() > 1 {
                item.closes("Close Session", Message::TabClose(Some(tab)))
            } else {
                item
            };
            tab_dnd::drop_zone(tab_dnd::drag_source(item.view(*p), pane, tab, i, name.to_string(), tab_dnd::Look::Nevoa(*p)), 1500 + i as u64, i)
        });
        let list = widget::column::with_children(items.collect::<Vec<_>>()).spacing(set.side.between).width(Length::Fill);
        let list = widget::scrollable(list)
            .direction(lume_ui::thin_scrollbar())
            .class(cosmic::style::iced::Scrollable::Minimal)
            .height(Length::Fill);
        let sheet = sidebar::sheet(p, focused);
        let new = button("New Session", over).strong().icon(icons::add()).width(Length::Fill).on_press(Message::TabNew);
        container(widget::column::with_children(vec![stop::stop(list, p), new.view()]).spacing(set.side.between))
            .width(SIDE_W)
            .height(Length::Fill)
            .padding(Padding { top: 2.0, right: 8.0, bottom: 8.0, left: 8.0 })
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(sheet)),
                // On whole pixels, as the bar over it ends.
                snap: true,
                ..Default::default()
            })))
            .into()
    }

    fn nevoa_status(&self, p: &Palette) -> Element<'_, Message> {
        let (place, counts) = self.status_words();
        let part = |words: String| mono_line(words, Style::Subheadline).class(ink(p.fg_subtle));
        let mut row = widget::row::with_capacity(5).spacing(12).align_y(Alignment::Center);
        let place = widget::row::with_capacity(2).spacing(7).align_y(Alignment::Center).push(dot(p.success)).push(part(place));
        row = row.push(container(place).width(Length::Fill).clip(true));
        for words in counts {
            row = row.push(part(words));
        }
        let row = container(row).center_y(STATUS_H - tokens::now().sheet.line_w).padding([0.0, 13.0]).width(Length::Fill);
        widget::column::with_children(vec![rule(p), row.into()]).into()
    }

    /// The header of `pane`: what runs in it, and its buttons.
    pub(crate) fn nevoa_pane_bar<'a>(
        &self,
        pane: pane_grid::Pane,
        name: String,
        maximized: bool,
    ) -> pane_grid::TitleBar<'a, Message, cosmic::Theme, cosmic::Renderer> {
        let p = &self.window_look();
        let focused = pane == self.pane_model.focused();
        let (mark, of_name) = if focused { (p.success, p.fg) } else { (p.control.ink_3, p.fg_subtle) };
        let name = widget::row::with_capacity(2)
            .spacing(DOT)
            .align_y(Alignment::Center)
            .push(dot(mark))
            .push(mono_line(name, Style::Footnote).class(ink(of_name)));
        let size = (PANE_BUTTON, PANE_GLYPH);
        let finds = self.find && self.find_pane == Some(pane);
        let (glyph, grows) = if maximized { (icons::restore(), "Restore") } else { (icons::maximize(), "Maximize") };
        let buttons = widget::row::with_children(vec![
            flat(icon::icon(icons::find()).size(PANE_GLYPH as u16), "Find", (PANE_BUTTON, PANE_BUTTON), Is { on: finds, quiet: finds, marked: None }, Message::PaneFind(pane), p),
            small(icons::split(), "Split Right", size, false, Message::PaneSplitTarget(pane, pane_grid::Axis::Vertical), p),
            small(icons::split_h(), "Split Down", size, false, Message::PaneSplitTarget(pane, pane_grid::Axis::Horizontal), p),
            small(glyph, grows, size, maximized, Message::PaneMaximizeTarget(pane), p),
            small(icons::close(), "Close Pane", size, false, Message::PaneCloseTarget(pane), p),
        ])
        .spacing(2);
        let ground = atop(if focused { p.control.fill_2 } else { p.control.fill }, p.window.page);
        pane_grid::TitleBar::new(container(name).center_y(lume::PANE_HEADER_H).clip(true))
            .controls(pane_grid::Controls::new(container(buttons).center_y(lume::PANE_HEADER_H)))
            .always_show_controls()
            .padding([0.0, 8.0])
            .class(filled(ground, [self.pane_corner(pane), 0.0, 0.0, 0.0]))
    }

    /// The panes' `grid`, with a line round the one in use, its header in it.
    /// `ground` is the terminal's.
    pub(crate) fn nevoa_panes<'a>(&'a self, grid: Element<'a, Message>, ground: Color) -> Element<'a, Message> {
        let (panes, focused) = (&self.pane_model.panes, self.pane_model.focused());
        let line = Outline {
            node: panes.layout(),
            pane: focused,
            whole: panes.maximized().is_some(),
            corner: self.pane_corner(focused),
            color: seen_on(self.window_look().mark(), ground),
        };
        iced::widget::Stack::with_children(vec![grid, Element::new(line)]).width(Length::Fill).height(Length::Fill).into()
    }

    /// The find bar's card; where it goes is `find_bar`'s.
    pub(crate) fn nevoa_find(&self) -> Element<'_, Message> {
        let p = self.window_look();
        let size = (FIND_BUTTON, FIND_GLYPH);
        let glass = container(icon::icon(icons::find()).size(FIND_GLYPH as u16)).padding(Padding { right: 2.0, left: 4.0, ..Padding::ZERO });
        let faint = p.fg_subtle;
        let glass = glass.class(cosmic::style::Container::Custom(Box::new(move |_| container::Style { icon_color: Some(faint), ..Default::default() })));
        let row = widget::row::with_children(vec![
            glass.into(),
            field::field(self.find_input(), false, p).into(),
            container(text::mono(self.find_words(), Style::Subheadline).class(ink(faint))).padding([0, 4]).into(),
            small(icons::arrow_up(), "Previous", size, false, Message::FindPrevious, &p),
            small(icons::arrow_down(), "Next", size, false, Message::FindNext, &p),
            small(icons::close(), "Close", size, false, Message::Find(false), &p),
        ])
        .spacing(4)
        .align_y(Alignment::Center);
        sheet::sheet(p, |_| row).corners(tokens::now().sheet.card_radius).padding([6, 8]).width(FIND_W).view()
    }
}

/// The tab that is dragged, on a surface of its own: solid, there is no glass
/// under it, and flat, for the surface ends where it does and would cut the
/// shadow.
pub fn ghost(name: String, p: Palette) -> Element<'static, ()> {
    let (t, p) = (&tokens::now().sheet, p.on_sheet());
    let name = container(one_line(name, Style::Subheadline, true)).max_width(TAB_W).center_y(GHOST_H).padding([0.0, 14.0]);
    name.class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        text_color: Some(p.fg),
        background: Some(Background::Color(p.sheet.solid)),
        border: Border { radius: t.card_radius.into(), width: t.line_w, color: p.control.line },
        ..Default::default()
    })))
    .into()
}

// ---------------------------------------------------------------------------
// A pane with several tabs, asked before it closes

/// The pane asked about, and which of the two buttons has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closing {
    pub pane: pane_grid::Pane,
    pub on_close: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosingMsg {
    Cancel,
    Close,
    /// The keyboard goes to the other button.
    Step,
    /// The button that has it is pressed.
    Press,
}

/// What is asked of a pane with `tabs` tabs: some may end meanwhile.
fn closing_title(tabs: usize) -> String {
    if tabs == 1 { "Close this pane and its tab?".to_string() } else { format!("Close this pane and its {tabs} tabs?") }
}

/// What `key` does while it is asked.
fn closing_key(key: &Key) -> Option<ClosingMsg> {
    match key {
        Key::Named(Named::Escape) => Some(ClosingMsg::Cancel),
        Key::Named(Named::Enter) => Some(ClosingMsg::Press),
        Key::Character(c) if c.as_str() == " " => Some(ClosingMsg::Press),
        Key::Named(Named::Tab | Named::ArrowLeft | Named::ArrowRight) => Some(ClosingMsg::Step),
        _ => None,
    }
}

/// Over the dialog, to hear the keyboard before anything under it: a key held
/// for it never reaches the terminal, nor a shortcut the tabs.
struct Keys;

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Keys {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _: &Tree,
        _: &mut cosmic::Renderer,
        _: &cosmic::Theme,
        _: &renderer::Style,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
    }

    fn update(
        &mut self,
        _: &mut Tree,
        event: &Event,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &cosmic::Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        match event {
            Event::Keyboard(keyboard::Event::KeyPressed { key, repeat, .. }) => {
                shell.capture_event();
                // A key held down is no answer.
                if let Some(message) = closing_key(key).filter(|_| !*repeat) {
                    shell.publish(Message::Closing(message));
                }
            }
            Event::Keyboard(keyboard::Event::KeyReleased { .. }) => shell.capture_event(),
            _ => {}
        }
    }
}

impl App {
    /// The question, over the whole window; none while nothing is asked.
    pub(crate) fn nevoa_closing(&self) -> Option<Element<'_, Message>> {
        let Closing { pane, on_close } = self.closing?;
        let tabs = self.pane_model.panes.get(pane)?.iter().count();
        let p = self.window_look();
        let said = dialog::dialog(closing_title(tabs), p)
            .body(text::body("Anything running in them will stop.").class(ink(p.fg_subtle)))
            .action(button("Cancel", p).focused(!on_close).on_press(Message::Closing(ClosingMsg::Cancel)))
            .action(button("Close Pane", p).kind(Kind::Danger).focused(on_close).on_press(Message::Closing(ClosingMsg::Close)));
        let said = dialog::scrim(said, Some(Message::Closing(ClosingMsg::Cancel)), p);
        Some(iced::widget::Stack::with_children(vec![said, Element::new(Keys)]).width(Length::Fill).height(Length::Fill).into())
    }
}

/// The bar and the underline cursors' thickness, in this set alone.
pub fn cursor_line() -> Option<f32> {
    on().then_some(CURSOR_LINE)
}

// ---------------------------------------------------------------------------
// The ⋯ menu

/// From the window's top to the menu.
pub fn menu_y() -> f32 {
    window::height() + MENU_GAP
}

fn theme_h() -> f32 {
    Style::Subheadline.line_height() + MENU_LABEL_GAP + tokens::now().segmented.small_height + MENU_THEME_GAP
}

/// How tall the menu is in this `shape`: [`Menu::height`] of [`more_menu`],
/// without making one, for its surface is placed on every frame.
pub fn menu_height(shape: Shape) -> f32 {
    let t = &tokens::now().menu;
    let rows = 6.0 + if shape.panes { 2.0 } else { 0.0 } + if shape.tabs { 1.0 } else { 0.0 };
    2.0 * t.card_pad + rows * t.row_h + 2.0 * (t.sep_h + 2.0 * t.sep_gap) + theme_h() + MENU_ZOOM_H
}

/// What the menu shows.
#[derive(Debug, Clone, Copy)]
pub struct More {
    pub theme: AppTheme,
    pub shape: Shape,
    pub maximized: bool,
    pub zoom: i32,
    /// Where the keyboard is.
    pub(crate) focused: Option<MenuItem>,
}

/// What a row of the menu says, and what its shortcut is of.
fn said(kind: MenuItem, maximized: bool) -> (&'static str, Option<KeyBindAction>) {
    match kind {
        MenuItem::TabNew => ("New Tab", Some(KeyBindAction::TabNew)),
        MenuItem::SplitVertical => ("Split Right", Some(KeyBindAction::PaneSplitVertical)),
        MenuItem::SplitHorizontal => ("Split Down", Some(KeyBindAction::PaneSplitHorizontal)),
        MenuItem::Find => ("Find in Pane…", Some(KeyBindAction::Find)),
        MenuItem::PaneToggleMaximized if maximized => ("Restore Layout", Some(KeyBindAction::PaneToggleMaximized)),
        MenuItem::PaneToggleMaximized => ("Expand Pane", Some(KeyBindAction::PaneToggleMaximized)),
        MenuItem::TabClose => ("Close Tab", Some(KeyBindAction::TabClose)),
        MenuItem::PaneClose => ("Close Pane", None),
        MenuItem::Prefs => ("Settings…", Some(KeyBindAction::Settings)),
        MenuItem::Shortcuts => ("Keyboard Shortcuts", None),
        // Drawn here, and not rows with a name.
        MenuItem::Theme(_) | MenuItem::Zoom(_) => ("", None),
    }
}

fn key_of(config: &shortcuts::ShortcutsConfig, action: Option<KeyBindAction>) -> Option<String> {
    action.and_then(|action| prefs::keys(config, action).into_iter().next())
}

/// How much wider than [`MENU_W`] the menu has to be for its longest row, of
/// all there may be: it is not to change with the tabs and the panes. A
/// multiple of 4, as its surface is.
pub(crate) fn menu_wider(config: &shortcuts::ShortcutsConfig) -> u16 {
    use MenuItem::{Find, PaneClose, PaneToggleMaximized, Prefs, Shortcuts, SplitHorizontal, SplitVertical, TabClose, TabNew};
    let rows = [TabNew, SplitVertical, SplitHorizontal, Find, PaneToggleMaximized, TabClose, PaneClose, Prefs, Shortcuts];
    let widest = rows.into_iter().flat_map(|kind| [said(kind, false), said(kind, true)]);
    let widest = widest.map(|(label, action)| menu::width_for(label, key_of(config, action).as_deref())).fold(MENU_W, f32::max);
    ((widest - MENU_W) / 4.0).ceil() as u16 * 4
}

/// The ⋯ menu. `p` is the look of its popup.
pub(crate) fn more_menu<'a>(config: &shortcuts::ShortcutsConfig, more: More, p: Palette) -> Menu<'a, Message> {
    let item = |kind: MenuItem, glyph: icon::Handle| -> Line<'a, Message> {
        let (label, action) = said(kind, more.maximized);
        let item = menu::item(label, kind.message()).icon(icon::icon(glyph).size(MENU_GLYPH as u16));
        match key_of(config, action) {
            Some(keys) => item.key(keys).into(),
            None => item.into(),
        }
    };
    let mut lines = vec![
        item(MenuItem::TabNew, icons::add()),
        item(MenuItem::SplitVertical, icons::split()),
        item(MenuItem::SplitHorizontal, icons::split_h()),
        item(MenuItem::Find, icons::find()),
    ];
    if more.shape.panes {
        let glyph = if more.maximized { icons::restore() } else { icons::maximize() };
        lines.push(item(MenuItem::PaneToggleMaximized, glyph));
    }
    if more.shape.tabs {
        lines.push(item(MenuItem::TabClose, icons::close()));
    }
    if more.shape.panes {
        lines.push(item(MenuItem::PaneClose, icons::close()));
    }
    let on_sheet = p.on_sheet();
    lines.extend([
        menu::separator(),
        menu::own(leaves(menu_theme(more, &on_sheet), more), theme_h()),
        menu::own(leaves(menu_zoom(more, &on_sheet), more), MENU_ZOOM_H),
        menu::separator(),
        item(MenuItem::Prefs, icons::prefs()),
        item(MenuItem::Shortcuts, crate::menu::icon_keyboard()),
    ]);
    let rows = rows(more.shape);
    let lit = rows.iter().position(|row| row.is_some() && *row == more.focused);
    menu(lines, p).width(MENU_W + f32::from(more.shape.wider)).lit(lit).on_pointer(move |i| Message::MenuPoint(rows.get(i).copied().flatten()))
}

/// A line of controls: the pointer that moves on it has left the row it was
/// on, which is not to be what Enter presses after one of them is.
fn leaves<'a>(line: Element<'a, Message>, more: More) -> Element<'a, Message> {
    let area = widget::mouse_area(line);
    if more.focused.is_some() { area.on_move(|_| Message::MenuPoint(None)).into() } else { area.into() }
}

/// What each line of [`more_menu`] is, where it is a row.
fn rows(shape: Shape) -> Vec<Option<MenuItem>> {
    use MenuItem::{Find, PaneClose, PaneToggleMaximized, Prefs, Shortcuts, SplitHorizontal, SplitVertical, TabClose, TabNew};
    let mut rows = vec![Some(TabNew), Some(SplitVertical), Some(SplitHorizontal), Some(Find)];
    rows.extend(shape.panes.then_some(Some(PaneToggleMaximized)));
    rows.extend(shape.tabs.then_some(Some(TabClose)));
    rows.extend(shape.panes.then_some(Some(PaneClose)));
    rows.extend([None, None, None, None, Some(Prefs), Some(Shortcuts)]);
    rows
}

fn menu_theme<'a>(more: More, p: &Palette) -> Element<'a, Message> {
    let label = text::emphasized("Appearance", Style::Subheadline).class(ink(p.fg_subtle));
    let label = container(label).padding(Padding { left: tokens::now().menu.text_pad_l, ..Padding::ZERO });
    let themes = [("Auto", AppTheme::System), ("Light", AppTheme::Light), ("Dark", AppTheme::Dark)];
    let marked = themes.iter().position(|(_, of)| more.focused == Some(MenuItem::Theme(*of)));
    let items = themes.map(|(label, of)| (Cow::Borrowed(label), more.theme == of, MenuItem::Theme(of).message()));
    let choices = segmented(items.into(), *p).small().fill().focused(marked);
    // As much under it as is told in `theme_h`.
    let choices = container(choices.view()).padding(Padding { right: MENU_CONTROL_X, bottom: MENU_THEME_GAP, left: MENU_CONTROL_X, ..Padding::ZERO });
    widget::column::with_children(vec![label.into(), choices.into()]).spacing(MENU_LABEL_GAP).into()
}

/// Smaller, how large the text is (pressed: as at first), larger.
fn menu_zoom<'a>(more: More, p: &Palette) -> Element<'a, Message> {
    let set = tokens::now();
    let t = &set.stepper;
    let part = |content: Element<'a, Message>, name, width: f32, step: i8| {
        let is = Is { marked: Some(more.focused == Some(MenuItem::Zoom(step))), ..Is::default() };
        flat(content, name, (width, t.height), is, MenuItem::Zoom(step).message(), p)
    };
    let sign = |glyph: icon::Handle| Element::from(icon::icon(glyph).size(PANE_GLYPH as u16));
    let zoom = text::text(format!("{}%", more.zoom), Style::Readout).wrapping(Wrapping::None);
    let steps = widget::row::with_children(vec![
        part(sign(lume_ui::icons::remove()), "Smaller Text", t.button, -1),
        part(zoom.into(), "Default Text Size", t.value_min_w + 2.0 * t.value_pad_x, 0),
        part(sign(lume_ui::icons::add()), "Larger Text", t.button, 1),
    ]);
    let steps = container(steps).class(filled(p.control.top, t.radius));
    let faint = p.fg_subtle;
    let glass = container(icon::icon(crate::menu::icon_zoom()).size(MENU_GLYPH as u16))
        .center_x(set.menu.icon_col)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style { icon_color: Some(faint), ..Default::default() })));
    let row = widget::row::with_children(vec![glass.into(), text::text("Zoom", Style::Row).width(Length::Fill).into(), steps.into()])
        .spacing(set.menu.icon_gap)
        .align_y(Alignment::Center);
    container(row).padding(Padding { right: MENU_CONTROL_X, left: set.menu.text_pad_l, ..Padding::ZERO }).into()
}

// ---------------------------------------------------------------------------
// The preferences

fn send(message: PrefsMsg) -> Message {
    Message::Prefs(message)
}

/// The choices of a row, `now` the one in use.
fn choices<'a, T: PartialEq + Copy>(of: &[(&'static str, T)], now: T, message: impl Fn(T) -> PrefsMsg, p: &Palette) -> Element<'a, Message> {
    segmented(of.iter().map(|&(label, value)| (Cow::Borrowed(label), value == now, send(message(value)))).collect(), *p).view()
}

/// A row that is on or off, pressed anywhere on it.
fn switched<'a>(title: &'static str, detail: impl Into<Cow<'a, str>>, on: bool, message: fn(bool) -> PrefsMsg, p: &Palette) -> group::Row<'a, Message> {
    group::row(title).detail(detail).trailing(switch(on, move |on| send(message(on)), *p)).on_press(send(message(!on)))
}

/// A slider's row, its value written after it.
fn slid<'a>(control: Element<'a, Message>, value: String, p: &Palette) -> Element<'a, Message> {
    let value = container(text::mono(value, Style::Callout).class(ink(p.fg_subtle))).width(VALUE_W).align_x(Alignment::End);
    widget::row::with_children(vec![container(control).width(SLIDER_W).into(), value.into()]).spacing(10).align_y(Alignment::Center).into()
}

/// A card of the palettes' grid.
fn tile<'a>(content: Element<'a, Message>, selected: bool, press: Option<Message>, p: &Palette) -> Element<'a, Message> {
    let set = tokens::now();
    let radius = set.sheet.card_radius;
    let card = sheet::card(*p, |p| {
        let [rest, hover, pressed] = plates(selected, &p);
        let style = move |plate: Option<Color>| {
            let mut s = widget::button::Style::new();
            s.background = plate.map(Background::Color);
            s.border_radius = radius.into();
            (s.text_color, s.icon_color) = (Some(p.fg), Some(p.fg));
            s
        };
        widget::button::custom(container(content).padding(CARD_PAD).width(Length::Fill))
            .padding(0)
            .width(Length::Fill)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| style(rest)),
                disabled: Box::new(move |_| style(rest)),
                hovered: Box::new(move |_, _| style(hover)),
                pressed: Box::new(move |_, _| style(pressed)),
            })
            .on_press_maybe(press)
    });
    focus::ring(card.width(Length::Fill).view(), radius, p).into()
}

/// The preferences' `card` in the middle of the window. It comes from a little
/// under its place, over what dims the window, which stays where it is.
fn prefs_place<'a>(card: impl Into<Element<'a, Message>>, shown: f32) -> Element<'a, Message> {
    let card = container(card).max_width(PREFS_W).max_height(PREFS_H);
    // One container alone round it: the card fills what it is given, so that
    // a second one would be as wide as the window, with the card at its left.
    container(lume_ui::appear(card, shown, 8.0, 0.96)).padding(22).center_x(Length::Fill).center_y(Length::Fill).into()
}

/// One of the font's symbols, for a button: as heavy as the menus' own.
fn glyph<'a>(of: Symbol, size: f32) -> text::Text<'a> {
    symbol(of, size, Style::Row.weight())
}

impl App {
    pub(crate) fn nevoa_prefs(&self, page: Page) -> Element<'_, Message> {
        let shown = self.prefs_anim.map_or(1.0, |anim| anim.value());
        let p = self.window_look();
        let set = &tokens::now().window;
        let pages = [("Appearance", Page::Appearance), ("Behaviour", Page::Behaviour), ("Shortcuts", Page::Shortcuts)];
        let pages = pages.map(|(label, of)| (Cow::Borrowed(label), of == page, send(PrefsMsg::Page(of))));
        let pages = segmented(pages.into(), p).icons(vec![icons::half(), icons::prefs(), crate::menu::icon_keyboard()]);
        let head = widget::row::with_children(vec![
            // As wide as the button at the other end.
            widget::Space::new().width(set.apart).into(),
            container(pages).center_x(Length::Fill).into(),
            window::apart(icons::close(), "Close", p, send(PrefsMsg::Close)),
        ])
        .align_y(Alignment::Center);
        let head = container(head).center_y(PREFS_HEAD - 1.0).padding([0.0, PREFS_HEAD_X]);
        let body = match (page, &self.draft) {
            (Page::Appearance, Some(draft)) => self.nevoa_palette_editor(draft, &p),
            (Page::Appearance, None) => self.nevoa_appearance(&p),
            (Page::Behaviour, _) => self.nevoa_behaviour(&p),
            (Page::Shortcuts, _) => self.nevoa_shortcuts(&p),
        };
        let body = widget::scrollable(container(body).padding(PREFS_PAD).width(Length::Fill))
            .direction(lume_ui::thin_scrollbar())
            .class(cosmic::style::iced::Scrollable::Minimal)
            .height(Length::Fill);
        let body = container(body).padding(Padding { bottom: 4.0, ..Padding::ZERO });
        let content = widget::column::with_children(vec![head.into(), rule(&p), body.into()]).height(Length::Fill);
        let card: Element<'_, Message> = sheet::sheet(p, |_| content).width(Length::Fill).view();
        let card = widget::mouse_area(card).on_press(send(PrefsMsg::Nop));
        let under = dialog::scrim(widget::Space::new(), Some(send(PrefsMsg::Close)), p);
        iced::widget::Stack::with_children(vec![lume_ui::appear(under, shown, 0.0, 1.0), prefs_place(card, shown)]).into()
    }

    fn nevoa_appearance(&self, p: &Palette) -> Element<'_, Message> {
        let kind = self.color_scheme_kind();
        let current = self.config.syntax_theme(kind, None).0;
        let mut cards: Vec<Element<'_, Message>> = self
            .shown_palettes(kind, &current)
            .into_iter()
            .map(|palette| {
                let edit = matches!(palette.origin, Origin::Custom(_)).then(|| send(PrefsMsg::EditPalette(palette.name.clone())));
                let choose = send(PrefsMsg::Palette(palette.name.clone()));
                self.nevoa_card(&palette.scheme, palette.name.as_str(), palette.name == current, edit, Some(choose), p)
            })
            .collect();
        cards.push(self.nevoa_new_card(p));
        let bundled = self.palettes.iter().filter(|p| p.kind == kind && p.origin == Origin::Bundled).count();
        let modes = [("System", AppTheme::System), ("Light", AppTheme::Light), ("Dark", AppTheme::Dark)];
        let of_palettes = group(
            "",
            vec![
                group::row("Appearance Mode")
                    .detail("Follow LumeOS theme or lock Light / Dark")
                    .trailing(choices(&modes, self.config.app_theme, PrefsMsg::AppTheme, p)),
                switched(
                    "Show All Palettes",
                    format!("{bundled} additional palettes from Gogh / Ptyxis"),
                    self.show_all_palettes,
                    PrefsMsg::ShowAllPalettes,
                    p,
                ),
            ],
            *p,
        );
        let title = container(text::emphasized("Color Palette", Style::Subheadline).class(ink(p.fg_subtle))).padding(tokens::now().group.title_pad);
        let palettes = widget::column::with_children(vec![title.into(), prefs::in_threes(cards)]).spacing(tokens::now().group.title_gap);
        let palettes = widget::column::with_children(vec![palettes.into(), of_palettes.view()]).spacing(PALETTES_GAP);

        let range = f32::from(lume::MIN_OPACITY)..=f32::from(lume::MAX_OPACITY);
        let opacity = slider(range, f32::from(lume::MAX_OPACITY), |_| send(PrefsMsg::Opacity(lume::MAX_OPACITY)), *p).step(1.0).disabled();
        let range = f32::from(lume::MIN_PADDING)..=f32::from(lume::MAX_PADDING);
        let padding = slider(range, f32::from(self.lume.padding), |v| send(PrefsMsg::Padding(v.round() as u16)), *p)
            .step(1.0)
            .on_release(send(PrefsMsg::SaveLume));
        let chrome = group(
            "Window & Chrome",
            vec![
                group::row("Chrome Style")
                    .detail("Pill tabs, compact minimal header, or floating session sidebar")
                    .trailing(choices(&ChromeMode::ALL.map(|m| (m.label(), m)), self.lume.chrome_mode, PrefsMsg::ChromeMode, p)),
                group::row("Background Opacity")
                    .detail("Temporarily disabled while blur & transparency are being reworked")
                    .trailing(slid(opacity.into(), format!("{}%", lume::MAX_OPACITY), p)),
                group::row("Inner Padding")
                    .detail("Breathing room around terminal content")
                    .trailing(slid(padding.into(), format!("{}px", self.lume.padding), p)),
                switched("Bottom Status Bar", prefs::STATUS_BAR_SHOWS, self.lume.show_status_bar, PrefsMsg::ShowStatusBar, p),
            ],
            *p,
        );
        let size = f32::from(self.config.font_size);
        let typography = group(
            "Typography & Cursor",
            vec![
                group::row("Font Family").trailing(self.nevoa_fonts(p)),
                group::row("Font Size").trailing(stepper(size, 6.0, 40.0, 1.0, |v| send(PrefsMsg::FontSize(v.round() as u16)), *p).suffix(" pt")),
                group::row("Cursor Style")
                    .detail("Applied live to alacritty with smooth animation")
                    .trailing(choices(&CursorKind::ALL.map(|c| (c.label(), c)), self.lume.cursor_style, PrefsMsg::CursorStyle, p)),
            ],
            *p,
        );
        widget::column::with_children(vec![palettes.into(), chrome.view(), typography.view()]).spacing(PREFS_GAP).into()
    }

    /// The font in use and, open under it, the list to choose from: in the
    /// window, so solid.
    fn nevoa_fonts(&self, p: &Palette) -> Element<'_, Message> {
        let current = self.config.font_name.as_str();
        let toggle = send(PrefsMsg::Fonts(!self.fonts_open));
        let field = select(current, self.fonts_open, Some(toggle), Length::Shrink, *p);
        let field = popover(field).position(Position::Bottom).on_close(send(PrefsMsg::Fonts(false)));
        if !self.fonts_open {
            return field.into();
        }
        let lines = self.font_names.iter().enumerate();
        let lines = lines.map(|(i, name)| menu::item(name.as_str(), send(PrefsMsg::Font(i))).checked(name == current).into()).collect();
        field.popup(menu(lines, *p).width(FONTS_W).scroll(FONTS_H).view()).into()
    }

    /// A palette by its colours, a little screen with them, over its name.
    fn nevoa_card<'a>(&self, scheme: &ColorScheme, name: impl Into<Cow<'a, str>> + 'a, selected: bool, edit: Option<Message>, press: Option<Message>, p: &Palette) -> Element<'a, Message> {
        let screen = container(prefs::sample(scheme, self.term_font))
            .padding([7, 8])
            .width(Length::Fill)
            .height(text::px(SCREEN_H))
            .class(filled(prefs::hex(scheme.background), tokens::now().control.radius));
        let name = one_line(name, Style::Callout, true).width(Length::Fill);
        let side = text::px(CARD_NAME_H);
        let edit = edit.map(|edit| flat(glyph(sym::PENCIL, PANE_GLYPH), "Edit", (side, side), Is::default(), edit, p));
        // Its room is there in every card, so that no name moves.
        let side = text::px(PANE_GLYPH);
        let check = selected.then(|| glyph(sym::CHECKMARK, PANE_GLYPH).class(ink(p.on_card().mark())));
        let check = container(widget::row::with_capacity(1).push_maybe(check)).width(side);
        let foot = widget::row::with_capacity(3).spacing(4).align_y(Alignment::Center).push(name).push(check).push_maybe(edit);
        let content = widget::column::with_children(vec![screen.into(), container(foot).center_y(text::px(CARD_NAME_H)).into()]).spacing(CARD_GAP);
        tile(content.into(), selected, press, p)
    }

    fn nevoa_new_card(&self, p: &Palette) -> Element<'_, Message> {
        let faint = p.fg_subtle;
        let content = widget::column::with_children(vec![icon::icon(icons::add()).size(18).into(), text::callout("New Palette").class(ink(faint)).into()])
            .spacing(6)
            .align_x(Alignment::Center);
        let content = container(content)
            .center_x(Length::Fill)
            .center_y(text::px(SCREEN_H) + CARD_GAP + text::px(CARD_NAME_H))
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style { icon_color: Some(faint), ..Default::default() })));
        tile(content.into(), false, Some(send(PrefsMsg::NewPalette)), p)
    }

    fn nevoa_behaviour(&self, p: &Palette) -> Element<'_, Message> {
        let sessions = switched(
            "New Tabs Use Current Directory",
            "Open new tabs and split panes in the active working directory",
            self.config.tab_new_inherit_working_directory,
            PrefsMsg::InheritDir,
            p,
        );
        let rendering = switched(
            "Bright Bold Text",
            "Render bold text using the bright ANSI palette colors",
            self.config.use_bright_bold,
            PrefsMsg::BrightBold,
            p,
        );
        let groups = vec![group("Sessions", vec![sessions], *p).view(), group("Rendering", vec![rendering], *p).view()];
        widget::column::with_children(groups).spacing(PREFS_GAP).into()
    }

    fn nevoa_shortcuts(&self, p: &Palette) -> Element<'_, Message> {
        let config = shortcuts::ShortcutsConfig::new(self.config.shortcuts_custom.clone());
        let groups = prefs::SHORTCUT_GROUPS.iter().map(|(title, actions)| {
            let rows = actions.iter().map(|&action| {
                let keys = prefs::keys(&config, action).join(", ");
                let keys = if keys.is_empty() { "Disabled".to_string() } else { keys };
                group::row(shortcuts::action_label(action)).trailing(text::mono(keys, Style::Callout).class(ink(p.fg_subtle)))
            });
            group(*title, rows.collect(), *p).view()
        });
        widget::column::with_children(groups.collect::<Vec<_>>()).spacing(PREFS_GAP).into()
    }

    fn nevoa_palette_editor<'a>(&'a self, draft: &'a Draft, p: &Palette) -> Element<'a, Message> {
        let valid = palettes::from_hex(&draft.name, &draft.hex);
        let side = tokens::now().control.height;
        let title = if draft.id.is_some() { "Edit Palette" } else { "New Palette" };
        let head = widget::row::with_children(vec![
            flat(glyph(sym::CHEVRON_LEFT, FIND_GLYPH), "Back", (side, side), Is::default(), send(PrefsMsg::DraftCancel), p),
            text::headline(title).into(),
        ])
        .spacing(10)
        .align_y(Alignment::Center);
        let preview: Element<'a, Message> = match &valid {
            Some(scheme) => {
                let name = if draft.name.trim().is_empty() { "Custom Palette" } else { draft.name.as_str() };
                container(self.nevoa_card(scheme, name, false, None, None, p)).width(PREVIEW_W).into()
            }
            None => text::body("Some colors are not valid (#RRGGBB).").class(ink(p.fg_subtle)).into(),
        };
        let name = widget::text_input("Custom Palette", draft.name.as_str()).on_input(|v| send(PrefsMsg::DraftName(v))).width(240.0);
        let name = group::row("Name").trailing(field::field(name, false, *p));
        let line = p.control.line;
        let color = |i: usize| {
            let text = draft.hex[i].as_str();
            let color = palettes::parse_hex(text);
            let wrong = color.is_none() && !text.trim().is_empty();
            let fill = color.map(|c| Background::Color(Color::from_rgb8(c.r, c.g, c.b)));
            let swatch = container(widget::Space::new().width(SWATCH).height(SWATCH)).class(cosmic::style::Container::Custom(Box::new(move |_| {
                container::Style { background: fill, border: Border { radius: (SWATCH / 2.0).into(), width: 1.0, color: line }, ..Default::default() }
            })));
            let input = widget::text_input("#RRGGBB", text).on_input(move |v| send(PrefsMsg::DraftColor(i, v))).width(110.0);
            let control = widget::row::with_children(vec![swatch.into(), field::field(input, wrong, *p).into()]);
            group::row(palettes::FIELDS[i]).trailing(control.spacing(12).align_y(Alignment::Center))
        };
        let colors = |title: &'static str, of: std::ops::Range<usize>| group(title, of.map(&color).collect(), *p).view();
        let mut foot = widget::row::with_capacity(4).spacing(10);
        if draft.id.is_some() {
            foot = foot.push(button("Delete", *p).kind(Kind::Danger).on_press(send(PrefsMsg::DraftDelete)));
        }
        foot = foot
            .push(widget::Space::new().width(Length::Fill))
            .push(button("Cancel", *p).on_press(send(PrefsMsg::DraftCancel)))
            .push(button("Save", *p).kind(Kind::Primary).on_press_maybe(valid.is_some().then(|| send(PrefsMsg::DraftSave))));
        widget::column::with_children(vec![
            head.into(),
            preview,
            group("Palette", vec![name], *p).view(),
            colors("Window", 0..3),
            colors("Colors", 3..11),
            colors("Bright Colors", 11..19),
            foot.into(),
        ])
        .spacing(PREFS_GAP)
        .into()
    }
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
        for tool in [window::control(icons::more(), "Terminal Menu", false, p, Message::MenuToggle), widget::Space::new().height(tokens::now().tab.track_h).into()] {
            let tall = window::size_of(tool).height;
            assert!(tall > 0.0 && (window::height() - tall) / 2.0 >= 8.0, "{tall}");
        }
    }

    /// The page's side of the bar begins where the sessions end, and counts
    /// them once: the title is 14 px in.
    #[test]
    fn the_title_is_where_the_page_begins_beside_the_sessions() {
        if !on() {
            return;
        }
        let p = Palette::new(true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0);
        sidebar::declare(cosmic::iced::window::Id::unique(), SIDE_W, true);
        let bar = window::bar(lume_ui::lights::State::default(), p, |_| ());
        let bar = beside_sessions(bar, sessions_head(3, &over_sessions(&p, true)), "A session".to_owned());
        let words = lume_ui::shell::window::words(bar.view(), Size::new(900.0, 600.0));
        let at = |what: &str| words.iter().find(|(said, _)| said == what).unwrap_or_else(|| panic!("{what} in {words:?}")).1;
        assert_eq!(at("SESSIONS").x, HEAD_IN);
        assert_eq!(at("A session").x, SIDE_W + 14.0);
        let line = window::height() / 2.0;
        assert!((at("SESSIONS").center_y() - line).abs() <= 1.0 && (at("A session").center_y() - line).abs() <= 1.0, "{words:?}");
        sidebar::declare_bar(cosmic::iced::window::Id::unique(), true);
    }

    /// The menu's surface is placed by [`menu_height`]: what is drawn is that
    /// tall, whichever set is in use.
    #[test]
    fn the_menu_is_as_tall_as_its_surface_was_made_for() {
        let config = shortcuts::ShortcutsConfig::new(Default::default());
        for (panes, tabs) in [(false, false), (true, false), (false, true), (true, true)] {
            let shape = Shape { panes, tabs, wider: 0 };
            let more = More { theme: AppTheme::System, shape, maximized: false, zoom: 100, focused: None };
            let menu = more_menu(&config, more, Palette::current());
            assert!((menu.height() - menu_height(shape)).abs() < 0.01, "{shape:?}: {} and {}", menu.height(), menu_height(shape));
        }
    }

    /// The factory's and two the user may pick, in the dark and in the light.
    fn accents() -> impl Iterator<Item = (bool, Color)> {
        let picked = [Color::from_rgb8(0x00, 0x6E, 0xCE), Color::from_rgb8(0xFF, 0x95, 0x00)];
        [true, false].into_iter().flat_map(move |dark| [lume_ui::theme::accent(None, dark), picked[0], picked[1]].map(|accent| (dark, accent)))
    }

    /// The surface of the tab that is dragged is as large as the tab, so there
    /// is nothing of it out of it: a shadow would end in a rectangle.
    #[test]
    fn the_tab_that_is_dragged_casts_nothing() {
        use cosmic::iced::advanced::renderer::{Headless, Style as Ink};
        use cosmic::iced::mouse;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        if !on() {
            return;
        }
        let (at_x, room) = (40_usize, (240_usize, 120_usize));
        for (dark, accent) in accents() {
            let p = Palette::new(dark, accent, 1.0);
            let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
            let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
            let held: Element<'_, ()> = container(ghost("Garden".into(), p)).padding(at_x as f32).into();
            let mut ui = UserInterface::build(held, Size::new(room.0 as f32, room.1 as f32), Cache::default(), &mut renderer);
            let ink = Ink { icon_color: p.fg, text_color: p.fg, scale_factor: 1.0 };
            ui.draw(&mut renderer, &cosmic::theme::Theme::dark(), &ink, mouse::Cursor::Unavailable);
            let ground = Color::from_rgb8(0x00, 0xFF, 0x00);
            let rgba = renderer.screenshot(Size::new(room.0 as u32, room.1 as u32), 1.0, ground);
            let at = |x: usize, y: usize| <[u8; 3]>::try_from(&rgba[(y * room.0 + x) * 4..][..3]).unwrap();
            let tall = at_x..at_x + GHOST_H as usize;
            for (x, y) in (0..room.0).flat_map(|x| (0..room.1).map(move |y| (x, y))) {
                if x < at_x || !tall.contains(&y) {
                    assert_eq!(at(x, y), [0, 0xFF, 0], "dark {dark}, {x}, {y}");
                }
            }
            assert_eq!(at(at_x, at_x), [0, 0xFF, 0], "its corner is round");
            assert_ne!(at(at_x + 20, at_x + 4), [0, 0xFF, 0], "and it is there");
        }
    }

    /// What is on is seen on the header of a pane, in use or not, and tells
    /// the pointer over it and the button held down.
    #[test]
    fn what_is_on_is_seen_and_answers_the_pointer() {
        if !on() {
            return;
        }
        for (dark, accent) in accents() {
            let p = Palette::new(dark, accent, 1.0);
            for header in [p.control.fill, p.control.fill_2] {
                for plate in plates(true, &p) {
                    let under = atop(plate.unwrap(), atop(header, p.window.page));
                    let seen = contrast(p.mark(), under);
                    assert!(seen >= SEEN, "dark {dark}, {accent:?}: {seen:.2}");
                }
            }
            let [rest, hover, pressed] = plates(true, &p);
            assert!(rest != hover && rest != pressed);
            let [rest, hover, pressed] = plates(false, &p).map(|c| c.map_or(0.0, |c| c.a));
            assert!(rest < hover && hover < pressed, "dark {dark}: {rest} {hover} {pressed}");
        }
    }

    /// Whatever the terminal's palette, in the light and in the dark: those
    /// there are, and every gray one of the user's may have.
    #[test]
    fn the_line_round_the_pane_in_use_is_seen_on_every_palette() {
        let there_are = palettes::all(&cosmic_term::config::Config::default());
        let there_are = there_are.iter().map(|palette| (palette.name.clone(), prefs::hex(palette.scheme.background)));
        let grounds: Vec<_> = there_are.chain((0..=255).map(|v| (format!("gray {v}"), Color::from_rgb8(v, v, v)))).collect();
        for (dark, accent) in accents() {
            let mark = Palette::new(dark, accent, 1.0).mark();
            for (name, ground) in &grounds {
                let seen = contrast(seen_on(mark, *ground), *ground);
                assert!(seen >= SEEN, "{name}, dark {dark}, {accent:?}: {seen:.2}");
            }
        }
    }

    /// Whichever has the keyboard: a line that is one takes the pointer's move,
    /// and says the row it draws.
    #[test]
    fn the_menu_says_the_row_the_pointer_is_on() {
        use cosmic::iced::advanced::clipboard;
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let config = shortcuts::ShortcutsConfig::new(Default::default());
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = iced::futures::executor::block_on(new).expect("tiny-skia");
        for (panes, tabs) in [(false, false), (true, false), (false, true), (true, true)] {
            let shape = Shape { panes, tabs, wider: 0 };
            let of = |focused| more_menu(&config, More { theme: AppTheme::System, shape, maximized: false, zoom: 100, focused }, Palette::current());
            let rows = rows(shape);
            let height = of(None).height();
            // The first line that is no row is a separator, the theme and the zoom after it.
            let first = rows.iter().position(Option::is_none).unwrap();
            for (i, row) in rows.iter().enumerate() {
                let middle = |menu: &Menu<'_, Message>| (menu.line_y(i) + if i + 1 < rows.len() { menu.line_y(i + 1) } else { height - tokens::now().menu.card_pad }) / 2.0;
                for lit in [None, *row, Some(MenuItem::Shortcuts)] {
                    let menu = of(lit);
                    let at = iced::Point::new(MENU_W / 2.0, middle(&menu));
                    let mut ui = UserInterface::build(menu.view(), Size::new(MENU_W, height), Cache::default(), &mut renderer);
                    let mut said = Vec::new();
                    let _ = ui.update(&[Event::Mouse(mouse::Event::CursorMoved { position: at })], mouse::Cursor::Available(at), &mut renderer, &mut clipboard::Null, &mut said);
                    let said: Vec<_> = said.iter().filter_map(|m| if let Message::MenuPoint(row) = m { Some(*row) } else { None }).collect();
                    let want = match row {
                        Some(_) if lit != *row => vec![*row],
                        None if (first + 1..=first + 2).contains(&i) && lit.is_some() => vec![None],
                        _ => vec![],
                    };
                    assert_eq!(said, want, "{shape:?}, line {i}, lit {lit:?}");
                }
            }
        }
    }

    #[test]
    fn the_menu_is_as_wide_as_it_was_drawn_in_its_own_letters() {
        assert_eq!(menu_wider(&shortcuts::ShortcutsConfig::new(Default::default())), 0);
    }

    /// In a process of its own: how large the letters are is the program's.
    #[test]
    fn the_menu_is_as_wide_as_its_longest_row_in_large_letters() {
        const HERE: &str = "LUME_TERM_TEST_LARGE_LETTERS";
        if std::env::var_os(HERE).is_none() {
            let name = "nevoa::tests::the_menu_is_as_wide_as_its_longest_row_in_large_letters";
            let run = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env(HERE, "1").status().unwrap();
            assert!(run.success());
            return;
        }
        lume_ui::text::set_scale(18.0 / 13.0);
        let (wider, find) = (menu_wider(&shortcuts::ShortcutsConfig::new(Default::default())), menu::width_for("Find in Pane…", Some("Ctrl+Shift+F")));
        assert!(wider > 0 && wider % 4 == 0, "{wider} more");
        assert!(MENU_W + f32::from(wider) >= find, "{wider} more, and a row takes {find}");
    }

    #[test]
    fn the_preferences_are_in_the_middle_of_the_window() {
        use cosmic::iced::advanced::renderer::Headless;

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = iced::futures::executor::block_on(new).expect("tiny-skia");
        for (window, card) in [
            (Size::new(1024.0, 768.0), Rectangle { x: 172.0, y: 22.0, width: 680.0, height: 724.0 }),
            (Size::new(1600.0, 1000.0), Rectangle { x: 460.0, y: 120.0, width: 680.0, height: 760.0 }),
            (Size::new(500.0, 400.0), Rectangle { x: 22.0, y: 22.0, width: 456.0, height: 356.0 }),
        ] {
            let mut placed = prefs_place(widget::Space::new().width(Length::Fill).height(Length::Fill), 1.0);
            let mut tree = Tree::new(&placed);
            let node = placed.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, window));
            assert_eq!((node.size(), node.children()[0].bounds()), (window, card));
        }
    }

    #[test]
    fn a_pane_s_question_counts_its_tabs_and_hears_the_keyboard() {
        assert_eq!(closing_title(3), "Close this pane and its 3 tabs?");
        assert_eq!(closing_title(1), "Close this pane and its tab?");
        assert_eq!(closing_key(&Key::Named(Named::Escape)), Some(ClosingMsg::Cancel));
        assert_eq!(closing_key(&Key::Named(Named::Enter)), Some(ClosingMsg::Press));
        assert_eq!(closing_key(&Key::Character(" ".into())), Some(ClosingMsg::Press));
        assert_eq!(closing_key(&Key::Named(Named::Tab)), Some(ClosingMsg::Step));
        assert_eq!(closing_key(&Key::Character("y".into())), None);
    }

    /// What is behind the question hears no key; one held down answers nothing.
    #[test]
    fn the_question_keeps_the_keyboard_to_itself() {
        use cosmic::iced::advanced::clipboard;
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::advanced::widget::operation::{Operation, Outcome, focusable};
        use cosmic::iced::event::Status;
        use cosmic::iced::keyboard::{Location, Modifiers, key};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = iced::futures::executor::block_on(new).expect("tiny-skia");
        let behind = widget::button::custom(text::body("Behind")).on_press(Message::TabClose(None));
        let view = crate::layered(behind.into(), Some(Element::new(Keys)));
        let mut ui = UserInterface::build(view, Size::new(200.0, 100.0), Cache::default(), &mut renderer);
        // The button behind has the keyboard, as one pressed before may.
        let mut focus: Box<dyn Operation<()>> = Box::new(focusable::focus_next());
        loop {
            ui.operate(&renderer, focus.as_mut());
            match focus.finish() {
                Outcome::Chain(next) => focus = next,
                Outcome::None | Outcome::Some(()) => break,
            }
        }
        let press = |key: Key, repeat: bool| {
            Event::Keyboard(keyboard::Event::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: key::Physical::Code(key::Code::Enter),
                location: Location::Standard,
                modifiers: Modifiers::empty(),
                text: None,
                repeat,
            })
        };
        let mut send = |event: Event| {
            let mut messages = Vec::new();
            let (_, status) = ui.update(&[event], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
            assert_eq!(status, [Status::Captured]);
            messages
        };
        let enter = || Key::Named(Named::Enter);
        assert!(send(press(enter(), true)).is_empty(), "held down");
        assert!(send(press(Key::Character("x".into()), false)).is_empty(), "of nobody");
        assert!(matches!(send(press(enter(), false))[..], [Message::Closing(ClosingMsg::Press)]));
        assert!(matches!(send(press(Key::Named(Named::Escape), false))[..], [Message::Closing(ClosingMsg::Cancel)]));
    }

    #[test]
    fn the_first_pane_is_the_one_at_the_top_left() {
        use pane_grid::Axis::{Horizontal, Vertical};
        let (mut panes, first) = pane_grid::State::new(());
        assert_eq!(first_pane(panes.layout()), first);
        let (right, _) = panes.split(Vertical, first, ()).unwrap();
        panes.split(Horizontal, right, ()).unwrap();
        panes.split(Horizontal, first, ()).unwrap();
        assert_eq!(first_pane(panes.layout()), first);
    }

    #[test]
    fn the_line_is_round_the_pane_in_use() {
        let (mut panes, left) = pane_grid::State::new(());
        let (right, _) = panes.split(pane_grid::Axis::Vertical, left, ()).unwrap();
        let size = Size::new(801.0, 400.0);
        let line = |pane, whole| Outline { node: panes.layout(), pane, whole, corner: 0.0, color: Color::BLACK }.region(size).unwrap();
        assert_eq!(line(left, false), Rectangle { x: 0.0, y: 0.0, width: 400.0, height: 400.0 });
        assert_eq!(line(right, false), Rectangle { x: 401.0, y: 0.0, width: 400.0, height: 400.0 });
        assert_eq!(line(right, true), Rectangle::with_size(size));
    }
}
