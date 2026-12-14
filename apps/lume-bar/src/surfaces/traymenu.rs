//! Native DBusMenu (`com.canonical.dbusmenu`) popover for system-tray items.
//!
//! Loads the item's menu on demand in `on_open` (`tray::menu`, which invokes
//! `AboutToShow(0)` first), renders items with separators, disabled dimming,
//! checkmark/radio indicators, and drill-in submenus, and activates clicked
//! entries with `tray::menu_click` before closing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event as IcedEvent, Length, Padding, Subscription, event, keyboard,
};
use cosmic::widget::{self, container, image, svg, text};
use lume_shell_core::tray::MenuEntry;
use lume_shell_core::{icons, tray};
use lume_ui::palette::over;
use lume_ui::shell::menu_plate::MenuPlate;
use lume_ui::tokens::menu as tm;

use super::kit::{self, PAD};
use super::{Cx, Event, Request, Screen, Shared, Surface, SurfaceMsg, run};
use crate::{Look, Message};

// Measured by tokens::menu.
const ROW_H: f32 = tm::ROW_H;
const SEP_H: f32 = kit::MENU_SEP_H;
const PAD_V: f32 = tm::CARD_PAD;
/// The highlight's edge to the text.
const ROW_PAD: Padding = Padding { top: 0.0, bottom: 0.0, left: tm::TEXT_PAD_L, right: tm::TEXT_PAD_R };
const LEADING_W: f32 = 16.0;
/// Cap the scrollable list comfortably inside `Surface::MAX_HEIGHT` (686 px).
const MAX_LIST_H: f32 = 580.0;

/// Which tray item's DBusMenu to display.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub service: String,
    pub menu: String,
}

impl Target {
    pub fn from_item(item: &tray::Item) -> Self {
        Self { service: item.service.clone(), menu: item.menu.clone() }
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Sets the tray item whose menu will be loaded on open.
    Target(Target),
    /// Menu entries and pre-resolved icon paths returned by `on_open`.
    Loaded(u64, Option<Vec<MenuEntry>>, Vec<(i32, PathBuf, bool)>),
    /// Activates a leaf entry and closes the menu.
    Click(i32),
    /// Drills into a submenu by its entry id.
    EnterSubmenu(i32),
    /// Returns one level up from the active submenu.
    Back,
    /// Dismisses the active submenu or closes the menu (Escape).
    Close,
    /// The pointer came onto the row at `index` of the list, `y` its top.
    Hover(usize, f32),
    /// The pointer left the rows (or is on a disabled one).
    Leave,
    /// A frame while the highlight plate moves.
    Frame,
}

enum MenuIcon {
    Svg { handle: svg::Handle, symbolic: bool },
    Raster(image::Handle),
}

#[derive(Default)]
pub struct TrayMenu {
    target: Option<Target>,
    entries: Vec<MenuEntry>,
    icons: HashMap<i32, MenuIcon>,
    loading: bool,
    /// Stack of submenu ids while drilled in (empty = root level).
    submenu_stack: Vec<i32>,
    /// Generation counter so stale async loads are ignored.
    generation: u64,
    /// The rows' one highlight, sliding between them.
    plate: MenuPlate,
}

impl TrayMenu {
    pub(crate) fn set_target(&mut self, target: Target) {
        self.target = Some(target);
        self.entries.clear();
        self.icons.clear();
        self.submenu_stack.clear();
        self.loading = false;
        self.generation = self.generation.wrapping_add(1);
    }

    fn current_level(&self) -> (Option<String>, &[MenuEntry]) {
        let mut slice: &[MenuEntry] = &self.entries;
        let mut heading: Option<String> = None;
        for &id in &self.submenu_stack {
            if let Some(sub) = slice.iter().find(|e| e.id == id) {
                heading = Some(clean_label(&sub.label));
                slice = &sub.children;
            } else {
                break;
            }
        }
        (heading, slice)
    }
}

impl Surface for TrayMenu {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_tray_menu";
    const WIDTH: f32 = 240.0;
    const RADIUS: f32 = tm::CARD_RADIUS;
    const MENU: bool = true;

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.plate.reset();
        self.submenu_stack.clear();
        self.entries.clear();
        self.icons.clear();
        self.generation = self.generation.wrapping_add(1);
        let seq = self.generation;
        let Some(target) = self.target.clone() else {
            self.loading = false;
            return Task::none();
        };
        if target.service.is_empty() || target.menu.is_empty() || target.menu == "/" {
            self.loading = false;
            return Task::none();
        }
        self.loading = true;
        cosmic::task::future(async move {
            let loaded = tray::menu(&target.service, &target.menu).await;
            let icon_paths = match &loaded {
                Some(entries) => {
                    let names = collect_icon_names(entries);
                    if names.is_empty() {
                        Vec::new()
                    } else {
                        tokio::task::spawn_blocking(move || {
                            names
                                .into_iter()
                                .filter_map(|(id, name)| {
                                    let symbolic = name.ends_with("-symbolic");
                                    icons::lookup(&name).map(|p| (id, p, symbolic))
                                })
                                .collect()
                        })
                        .await
                        .unwrap_or_default()
                    }
                }
                None => Vec::new(),
            };
            Msg::Loaded(seq, loaded, icon_paths)
        })
    }

    fn on_close(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.loading = false;
        self.submenu_stack.clear();
        self.plate.reset();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Target(target) => {
                self.set_target(target);
            }
            Msg::Loaded(seq, loaded, icon_paths) => {
                if seq != self.generation {
                    return Task::none();
                }
                self.loading = false;
                self.plate.reset();
                self.entries = loaded.unwrap_or_default();
                self.icons = icon_paths
                    .into_iter()
                    .map(|(id, path, symbolic)| {
                        let ic = if is_svg(&path) {
                            MenuIcon::Svg { handle: svg::Handle::from_path(path), symbolic }
                        } else {
                            MenuIcon::Raster(image::Handle::from_path(path))
                        };
                        (id, ic)
                    })
                    .collect();
                cx.remeasure();
            }
            Msg::Click(id) => {
                cx.close();
                if let Some(target) = self.target.clone() {
                    let (service, menu_path) = (target.service, target.menu);
                    return run(async move { tray::menu_click(&service, &menu_path, id).await });
                }
            }
            Msg::EnterSubmenu(id) => {
                self.submenu_stack.push(id);
                self.plate.reset();
                cx.remeasure();
            }
            Msg::Back => {
                if self.submenu_stack.pop().is_some() {
                    self.plate.reset();
                    cx.remeasure();
                }
            }
            Msg::Hover(i, y) => self.plate.set(Some((i, y, ROW_H)), cx.shared.animations, Instant::now()),
            Msg::Leave => self.plate.set(None, cx.shared.animations, Instant::now()),
            Msg::Frame => {}
            Msg::Close => {
                if self.submenu_stack.pop().is_some() {
                    self.plate.reset();
                    cx.remeasure();
                } else {
                    cx.close();
                }
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        if self.loading {
            return container(
                container(text("Loading…").size(lume_ui::text::px(12.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
                    .padding([0, PAD as u16])
                    .height(ROW_H)
                    .align_y(Alignment::Center),
            )
            .padding([PAD_V as u16, 0])
            .width(Length::Fill)
            .into();
        }

        let (heading, level) = self.current_level();
        let items = filter_entries(level);
        let mut header_rows: Vec<Element<'a, Msg>> = Vec::new();
        let mut header_h = 0.0_f32;
        if let Some(title) = heading {
            header_rows.push(back_row(look, title));
            header_rows.push(kit::menu_sep(look));
            header_h = ROW_H + SEP_H;
        }

        if items.is_empty() {
            header_rows.push(
                container(text("No menu items").size(lume_ui::text::px(12.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
                    .padding([0, PAD as u16])
                    .height(ROW_H)
                    .align_y(Alignment::Center)
                    .into(),
            );
            return widget::column::with_children(header_rows)
                .padding([PAD_V as u16, 0])
                .width(Length::Fill)
                .into();
        }

        let has_leading = items.iter().any(|e| !e.separator && (e.toggle.is_some() || self.icons.contains_key(&e.id)));
        let mut list_rows: Vec<Element<'a, Msg>> = Vec::with_capacity(items.len());
        let mut list_h = 0.0_f32;
        let mut spans = kit::Spans::new();
        let now = Instant::now();
        for (i, entry) in items.into_iter().enumerate() {
            if entry.separator {
                list_rows.push(kit::menu_sep(look));
                list_h += SEP_H;
            } else {
                spans.push((list_h, ROW_H, entry.enabled.then_some(i)));
                let lit = self.plate.glow.level(i, now);
                list_rows.push(entry_row(look, entry, has_leading, self.icons.get(&entry.id), lit));
                list_h += ROW_H;
            }
        }

        let list_col =
            kit::plated(look, &self.plate, now, Self::WIDTH, tm::CARD_PAD, list_rows, spans, Msg::Hover, Msg::Leave);
        let cap = (MAX_LIST_H - header_h).max(ROW_H * 4.0);
        let body: Element<'a, Msg> = if list_h > cap {
            lume_ui::scroll::thin(list_col).height(cap).into()
        } else {
            list_col
        };

        if header_rows.is_empty() {
            container(body).padding([PAD_V as u16, 0]).width(Length::Fill).into()
        } else {
            header_rows.push(body);
            widget::column::with_children(header_rows)
                .padding([PAD_V as u16, 0])
                .width(Length::Fill)
                .into()
        }
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        let keys = event::listen_with(|ev, _, _| match ev {
            IcedEvent::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(keyboard::key::Named::Escape),
                ..
            }) => Some(Msg::Close),
            _ => None,
        });
        if self.plate.running(Instant::now()) {
            Subscription::batch([keys, cosmic::iced::window::frames().map(|_| Msg::Frame)])
        } else {
            keys
        }
    }
}

/// Builds the task sequence that targets and opens `traymenu` under `anchor`.
pub fn open_task(target: Target, anchor: WidgetId) -> Task<Message> {
    Task::done(cosmic::Action::App(Message::Surfaces(Event::Request(Request::Close("traymenu")))))
        .chain(Task::done(cosmic::Action::App(Message::Surfaces(Event::Msg(SurfaceMsg::traymenu(Msg::Target(target)))))))
        .chain(Task::done(cosmic::Action::App(Message::Surfaces(Event::Request(Request::Open("traymenu", Some(anchor)))))))
}

fn back_row<'a>(look: &Look, title: String) -> Element<'a, Msg> {
    let label = if title.is_empty() { "Back".to_string() } else { title };
    let content = widget::row::with_children(vec![
        kit::icon("chevron_left", 12.0, look.fg_subtle),
        container(
            text(label)
                .size(lume_ui::text::px(12.0))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .width(Length::Fill)
        .clip(true)
        .into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);

    row_button(look, content, Msg::Back, false)
}

fn entry_row<'a>(
    look: &Look,
    entry: &'a MenuEntry,
    has_leading: bool,
    icon: Option<&'a MenuIcon>,
    lit: f32,
) -> Element<'a, Msg> {
    let enabled = entry.enabled;
    let disabled_fg = over(look.card.bg, look.fg, 0.38);
    // Lit, the row's ink goes to the white on the accent plate.
    let ink = |c: Color| over(c, look.fg_on_accent, lit);
    let text_color = if enabled { ink(look.fg) } else { disabled_fg };
    let has_submenu = entry.children.iter().any(|c| c.visible);

    let mut cols: Vec<Element<'a, Msg>> = Vec::with_capacity(3);
    if has_leading {
        let leading = leading_indicator(look, entry.toggle.as_ref(), icon, enabled, disabled_fg, lit);
        cols.push(container(leading).width(LEADING_W).center_x(LEADING_W).center_y(ROW_H).into());
    }
    cols.push(
        container(
            text(clean_label(&entry.label))
                .size(lume_ui::text::px(lume_ui::text::SIZE_ROW))
                .font(cosmic::iced::Font { weight: lume_ui::text::WEIGHT_ROW, ..cosmic::font::default() })
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(text_color)),
        )
        .width(Length::Fill)
        .clip(true)
        .into(),
    );
    if has_submenu {
        let chev_color = if enabled { ink(look.fg_subtle) } else { disabled_fg };
        cols.push(kit::icon("chevron_right", 12.0, chev_color));
    }

    let content = widget::row::with_children(cols).spacing(tm::ICON_GAP).align_y(Alignment::Center);
    if !enabled {
        // No plate on a disabled row (its span lights nothing).
        return container(
            container(content)
                .padding(ROW_PAD)
                .height(ROW_H)
                .width(Length::Fill)
                .align_y(Alignment::Center),
        )
        .padding([0.0, tm::CARD_PAD])
        .into();
    }

    let msg = if has_submenu { Msg::EnterSubmenu(entry.id) } else { Msg::Click(entry.id) };
    row_button(look, content, msg, true)
}

fn leading_indicator<'a>(
    look: &Look,
    toggle: Option<&(String, i32)>,
    icon: Option<&'a MenuIcon>,
    enabled: bool,
    disabled_fg: Color,
    lit: f32,
) -> Element<'a, Msg> {
    let ink = |c: Color| over(c, look.fg_on_accent, lit);
    if let Some((kind, state)) = toggle {
        let active_color = if enabled { ink(look.accent) } else { disabled_fg };
        let muted_color = if enabled { ink(look.fg_subtle) } else { disabled_fg };
        return match kind.as_str() {
            "checkmark" => match *state {
                1 => kit::icon("checkmark_alt", 13.0, active_color),
                -1 => kit::icon("minus", 11.0, muted_color),
                _ => widget::Space::new().width(LEADING_W).into(),
            },
            "radio" => radio_indicator(*state == 1, active_color, muted_color),
            _ => widget::Space::new().width(LEADING_W).into(),
        };
    }

    match icon {
        Some(MenuIcon::Svg { handle, symbolic: true }) => {
            let color = if enabled { ink(look.fg) } else { disabled_fg };
            svg(handle.clone())
                .width(15)
                .height(15)
                .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
                .into()
        }
        Some(MenuIcon::Svg { handle, symbolic: false }) => {
            svg(handle.clone()).width(15).height(15).opacity(if enabled { 1.0_f32 } else { 0.4_f32 }).into()
        }
        Some(MenuIcon::Raster(handle)) => {
            image(handle.clone()).width(15).height(15).opacity(if enabled { 1.0_f32 } else { 0.4_f32 }).into()
        }
        None => widget::Space::new().width(LEADING_W).into(),
    }
}

fn radio_indicator<'a>(selected: bool, active: Color, ring: Color) -> Element<'a, Msg> {
    let border_color = if selected { active } else { ring };
    let inner: Element<'a, Msg> = if selected {
        container(widget::Space::new())
            .width(6)
            .height(6)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(active)),
                border: Border { radius: 3.0.into(), ..Default::default() },
                ..Default::default()
            })))
            .into()
    } else {
        widget::Space::new().into()
    };

    container(inner)
        .width(12)
        .height(12)
        .center_x(12)
        .center_y(12)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            border: Border {
                radius: 6.0.into(),
                width: if selected { 1.5 } else { 1.0 },
                color: border_color,
            },
            ..Default::default()
        })))
        .into()
}

/// A row's button. `plated`, it sits on the list's plate (no hover veil of
/// its own); otherwise (the Back row) it keeps the veil.
fn row_button<'a>(look: &Look, content: impl Into<Element<'a, Msg>>, on_press: Msg, plated: bool) -> Element<'a, Msg> {
    let (fg, hover, pressed) = (look.fg, look.card.row_hover, look.card.row_pressed);
    let veil = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = tm::HIGHLIGHT_RADIUS.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    container(
        widget::button::custom(
            container(content)
                .padding(ROW_PAD)
                .height(ROW_H)
                .width(Length::Fill)
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| veil(None)),
            disabled: Box::new(move |_| veil(None)),
            hovered: Box::new(move |_, _| veil((!plated).then_some(hover))),
            // On a plate the accent shows the press; a grey veil would cover it.
            pressed: Box::new(move |_, _| veil((!plated).then_some(pressed))),
        })
        .on_press(on_press),
    )
    .padding(Padding { top: 0.0, bottom: 0.0, left: tm::CARD_PAD, right: tm::CARD_PAD })
    .into()
}

/// Filters hidden entries, blank filler entries, and leading/trailing/duplicate separators.
fn filter_entries(entries: &[MenuEntry]) -> Vec<&MenuEntry> {
    let mut out: Vec<&MenuEntry> = Vec::with_capacity(entries.len());
    for entry in entries {
        if !entry.visible {
            continue;
        }
        if entry.separator {
            if out.last().is_some_and(|prev| !prev.separator) {
                out.push(entry);
            }
            continue;
        }
        let has_content = !clean_label(&entry.label).is_empty()
            || entry.toggle.is_some()
            || !entry.icon_name.is_empty()
            || entry.children.iter().any(|c| c.visible);
        if has_content {
            out.push(entry);
        }
    }
    while out.last().is_some_and(|e| e.separator) {
        out.pop();
    }
    out
}

/// Strips GTK (`_`) and Qt (`&`) mnemonic markers while preserving escaped doubles (`__`, `&&`).
fn clean_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' || c == '&' {
            if chars.peek() == Some(&c) {
                out.push(c);
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

fn collect_icon_names(entries: &[MenuEntry]) -> Vec<(i32, String)> {
    fn walk(entries: &[MenuEntry], out: &mut Vec<(i32, String)>) {
        for e in entries {
            if !e.visible {
                continue;
            }
            if !e.separator && e.toggle.is_none() && !e.icon_name.is_empty() {
                out.push((e.id, e.icon_name.clone()));
            }
            if !e.children.is_empty() {
                walk(&e.children, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(entries, &mut out);
    out
}

fn is_svg(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}
