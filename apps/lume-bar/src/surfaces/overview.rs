//! The overview (modules/overview: Overview.qml, OverviewGrid.qml,
//! OverviewWindow.qml): everything open on every monitor, in one card under
//! the bar on the focused screen. One row per monitor; the monitors' numbers
//! line up in the desk's columns, each a card with a link button between two
//! neighbours; the special workspace in a row of its own. Arrows walk the
//! grid, Tab goes in reading order, Enter goes there, Esc closes.
//!
//! The layout is lume_shell_core::overview (a pure port of the grid's
//! geometry); this file draws it and answers the pointer and the keys.
//!
//! Cost: nothing while closed. Open, the desk's state is read once over
//! Hyprland's socket, every window is captured ONCE (one-shot
//! toplevel-export, never a live stream: a live one repaints its whole
//! monitor on every refresh), and a slow tick looks for windows that were
//! resized or appeared, to capture those again.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::border::Radius;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::runtime::image as image_cache;
use cosmic::iced::widget::{column, image, pin, stack, svg};
use cosmic::iced::{Alignment, Border, Color, ContentFit, Event, Length, Subscription, event, window};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::capture::{Capturer, Frame};
use lume_shell_core::hypr::{self, Client};
use lume_shell_core::overview::{self as ov, Cell, Desk, Grid, Input, Key as CellKey, Kind, Rect};
use lume_shell_core::icons;

use super::{Cx, Placement, Screen, Shared, Surface, run};
use crate::Look;
use crate::symbols;

/// The card's padding around the grid (Overview.qml `padding`).
const PAD: f32 = 16.0;
/// The shadow room PanelSurface keeps around its card (`Theme.size.popupMargin`).
const MARGIN: f32 = 8.0;
/// Air the grid leaves on the screen, each way (Overview.qml `- 48`).
const AIR: f32 = 48.0;
/// The bar's band (`Theme.size.barHeight`).
const BAR_H: f32 = 38.0;
/// A window thumbnail's own corners (thumb.frag `radius`).
const WIN_RADIUS: f32 = 12.0;
/// How often an open overview looks for resized or new windows.
const TICK: Duration = Duration::from_millis(1000);
/// Maximum physical capture longest side for overview window thumbnails.
const CAPTURE_MAX_PX: u32 = 512;
/// After a go with the pointer left where it is, the keyboard follows once
/// the card has gone (Hypr.qml `stillTimer`).
const STILL_AFTER: Duration = Duration::from_millis(300);
/// Wait past the popover close dissolve (`BAR_POPUP_OUT` + `EXIT_GRACE`) before
/// evicting cached thumbnails so the closing card never flickers while fading.
const EVICT_AFTER_CLOSE: Duration = Duration::from_millis(650);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Move(i32, i32),
    Next,
    Enter,
    Close,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Key(Cmd),
    Tick,
    CapturerReady(Option<Capturer>),
    /// A capture came back: its generation, the window and the size it had.
    Captured(u64, String, [i32; 2], Option<Frame>),
    Desk(Desk),
    CellEnter(String),
    CellLeave(String),
    /// Left click on a box's empty part or margin.
    Go(String),
    /// Right click on a box (or a window in it).
    Peek(String),
    WinEnter(String),
    WinLeave(String),
    WinClick(String),
    WinClose(String),
    Link(usize, usize),
    /// Fires after the close dissolve finishes to evict dropped thumbnail textures.
    EvictClosed,
}

/// One window's capture.
struct Thumb {
    frame: Frame,
    /// The window's size when captured (a resize asks for a new one).
    size: [i32; 2],
}

#[derive(Default)]
pub struct Overview {
    /// The desk's columns and links, read over the socket the first time
    /// they are wanted after an open (the card's width depends on them).
    desk: RefCell<Desk>,
    desk_read: StdCell<bool>,
    /// The screen it opened on (a special workspace that does not exist yet
    /// opens there).
    screen: String,
    /// What the screen leaves for the grid.
    avail: (f32, f32),
    /// The grid's width as the card opened: the card never grows past it
    /// (its layer was sized then).
    inner_w: StdCell<f32>,
    /// Numbers past the homes, asked for on a monitor (Hypr.asked).
    asked: BTreeMap<i32, String>,
    /// The keyboard's choice (OverviewGrid `pickedId`): None follows the focus.
    picked: Option<String>,
    hover_cell: Option<String>,
    hover_win: Option<String>,
    capturer: Option<Option<Capturer>>,
    capturer_starting: bool,
    /// Whether the overview is currently open (guards late `CapturerReady`).
    open: bool,
    /// Bumped on every open and close: a capture from before is dropped.
    epoch: u64,
    thumbs: HashMap<String, Thumb>,
    /// Windows with a capture under way.
    pending: Vec<String>,
    /// Cut thumbnails, by window: the cut they were made for.
    cuts: RefCell<HashMap<String, ([u32; 4], image::Handle)>>,
    /// Thumbnail image ids replaced during `cut()` while open, pending eviction.
    stale_cuts: RefCell<Vec<image_cache::Id>>,
    /// Thumbnail image ids collected on close, evicted once the close dissolve ends.
    evict_ids: Vec<image_cache::Id>,
    icons: RefCell<HashMap<String, Option<AppIcon>>>,
}

#[derive(Clone)]
enum AppIcon {
    Svg(svg::Handle),
    Raster(image::Handle),
}

impl Overview {
    fn input<'a>(&'a self, st: &'a hypr::State, desk: &'a Desk) -> Input<'a> {
        Input { hypr: st, desk, screen: &self.screen, asked: &self.asked }
    }

    /// The desk's state, read now if this open has not read it yet.
    fn desk(&self) -> Desk {
        if !self.desk_read.get() {
            *self.desk.borrow_mut() = desk_now();
            self.desk_read.set(true);
        }
        self.desk.borrow().clone()
    }

    /// The grid as Hyprland is now on a screen leaving `avail`, no wider
    /// than the card it opened with.
    fn grid_in(&self, st: &hypr::State, desk: &Desk, screen: &str, avail: (f32, f32)) -> Grid {
        let cap = self.inner_w.get();
        let w = if cap > 0.0 { avail.0.min(cap + 0.5) } else { avail.0 };
        let input = Input { hypr: st, desk, screen, asked: &self.asked };
        ov::fit(&input, w, avail.1)
    }

    /// The grid on the screen it opened on. Its first measure with
    /// Hyprland's state caps the card (a preview gets the state late).
    fn grid(&self, st: &hypr::State) -> Grid {
        let grid = self.grid_in(st, &self.desk(), &self.screen, self.avail);
        if self.inner_w.get() == 0.0 && !st.monitors.is_empty() {
            self.inner_w.set(grid.width);
        }
        grid
    }

    /// The box the keys point at: the picked one, else the focused one.
    fn selected(&self, st: &hypr::State, grid: &Grid) -> Option<usize> {
        self.picked
            .as_ref()
            .and_then(|id| grid.cells.iter().position(|c| ov::cell_id(c) == *id))
            .or_else(|| grid.cells.iter().position(|c| ov::focused_box(st, c)))
    }

    fn icon(&self, class: &str) -> Option<AppIcon> {
        self.icons
            .borrow_mut()
            .entry(class.to_string())
            .or_insert_with(|| {
                icons::for_class(class).map(|p: PathBuf| {
                    if p.extension().is_some_and(|e| e == "svg") {
                        AppIcon::Svg(svg::Handle::from_path(p))
                    } else {
                        AppIcon::Raster(image::Handle::from_path(p))
                    }
                })
            })
            .clone()
    }

    /// Captures the windows in a box that have none, or one of another size.
    fn capture(&mut self, st: &hypr::State) -> Task<Msg> {
        if !self.open {
            return Task::none();
        }
        let capturer = match &self.capturer {
            Some(Some(c)) => c.clone(),
            Some(None) => return Task::none(),
            None => {
                if self.capturer_starting {
                    return Task::none();
                }
                self.capturer_starting = true;
                return cosmic::task::future(async move {
                    Msg::CapturerReady(tokio::task::spawn_blocking(Capturer::new).await.ok().flatten())
                });
            }
        };
        let grid = self.grid(st);
        let density = st
            .monitors
            .iter()
            .find(|m| m.name == self.screen)
            .map_or(1.0, |m| (m.scale as f32).clamp(1.0, 1.5));
        let mut tasks = Vec::new();
        for c in &st.clients {
            if !c.mapped || self.pending.contains(&c.address) {
                continue;
            }
            let Some(cell) = cell_of(&grid, c) else { continue };
            if self.thumbs.get(&c.address).is_some_and(|t| same_size(t.size, c.size)) {
                continue;
            }
            let max = ((cell.rect.w.max(cell.rect.h) * density).ceil() as u32).clamp(128, CAPTURE_MAX_PX);
            let (epoch, address, class, title, size, capturer) = (
                self.epoch,
                c.address.clone(),
                c.class.clone(),
                c.title.clone(),
                c.size,
                capturer.clone(),
            );
            self.pending.push(address.clone());
            tasks.push(cosmic::task::future(async move {
                let frame = capturer.grab_window(&address, &class, &title, max).await;
                Msg::Captured(epoch, address, size, frame)
            }));
        }
        Task::batch(tasks)
    }

    /// Where a box's click goes (OverviewGrid `activate`).
    fn activate(&mut self, st: &hypr::State, cell: &Cell, cx: &mut Cx) -> Task<Msg> {
        cx.close();
        match cell.kind {
            Kind::Add => match ov::new_on(st, &self.desk(), &cell.monitor) {
                Some(id) => {
                    self.asked.insert(id, cell.monitor.clone());
                    let monitor = cell.monitor.clone();
                    let (st, desk) = (st.clone(), self.desk());
                    run(async move {
                        ov::go_new(&st, &desk, &monitor).await;
                    })
                }
                None => Task::none(),
            },
            Kind::Special => {
                let (name, screen) = (special_name(cell), self.screen.clone());
                run(async move { ov::go_special(&name, &screen).await })
            }
            Kind::Ws | Kind::Home => {
                let id = cell.id;
                run(async move { ov::go(id).await })
            }
        }
    }

    /// Left click on a box: as `activate`, the pointer left where it is.
    fn go_to(&mut self, st: &hypr::State, cell: &Cell, cx: &mut Cx) -> Task<Msg> {
        if !matches!(cell.kind, Kind::Ws | Kind::Home) {
            return self.activate(st, cell, cx);
        }
        cx.close();
        let id = cell.id;
        run(async move {
            ov::go_still(id).await;
            tokio::time::sleep(STILL_AFTER).await;
            ov::still_keyboard(id).await;
        })
    }

    /// Right click: that workspace on its monitor alone (OverviewGrid `peek`).
    fn peek(&mut self, st: &hypr::State, cell: &Cell, cx: &mut Cx) -> Task<Msg> {
        match cell.kind {
            Kind::Add => Task::none(),
            Kind::Special => self.activate(st, cell, cx),
            Kind::Ws | Kind::Home => {
                cx.close();
                let (monitor, id) = (cell.monitor.clone(), cell.id);
                self.asked.insert(id, monitor.clone());
                run(async move { ov::show_on(&monitor, id, true).await })
            }
        }
    }
}

impl Surface for Overview {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_overview";
    /// Before the first open (the preview's fallback).
    const WIDTH: f32 = 1200.0;
    const PLACEMENT: Placement = Placement::TopCenter;
    const SERVICES: &'static [&'static str] = &["hypr"];
    const KEYBOARD: bool = true;
    const PIECE: Option<&'static str> = Some("overview");
    const SHORTCUT: Option<(&'static str, &'static str)> =
        Some(("overview-toggle", "Overview: everything open on every monitor"));

    fn max_height(&self, screen: &Screen) -> f32 {
        (screen.height - super::TOP - MARGIN).max(200.0)
    }

    /// As wide as the grid on that screen (asked as the card opens, then
    /// on every frame: capped by `inner_w` once open).
    fn width(&self, shared: &Shared, screen: &Screen) -> f32 {
        self.grid_in(&shared.hypr, &self.desk(), &screen.name, avail(screen)).width + 2.0 * PAD
    }

    fn on_open(&mut self, shared: &Shared, screen: &Screen) -> Task<Msg> {
        self.open = true;
        self.screen = screen.name.clone();
        self.avail = avail(screen);
        self.inner_w.set(0.0);
        self.grid(&shared.hypr);
        self.picked = None;
        self.hover_cell = None;
        self.hover_win = None;
        self.epoch = self.epoch.wrapping_add(1);
        self.pending.clear();
        let mut stale = std::mem::take(&mut self.evict_ids);
        stale.extend(self.stale_cuts.borrow_mut().drain(..));
        Task::batch([image_cache::evict(stale), self.capture(&shared.hypr)])
    }

    fn on_close(&mut self) {
        // Release all thumbnails immediately; keep the lazy capture handle (asleep
        // at rest with 0% CPU and 0 B SHM) so reopening does not pay thread/socket init.
        self.open = false;
        self.epoch = self.epoch.wrapping_add(1);
        self.thumbs.clear();
        self.pending.clear();
        self.evict_ids.extend(self.cuts.borrow_mut().drain().map(|(_, (_, h))| h.id()));
        self.evict_ids.extend(self.stale_cuts.borrow_mut().drain(..));
        self.inner_w.set(0.0);
        // Read again on the next open: a link may change from a key bind.
        self.desk_read.set(false);
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        let st = cx.shared.hypr.clone();
        match msg {
            Msg::Key(Cmd::Close) => cx.close(),
            Msg::Key(Cmd::Enter) => {
                let grid = self.grid(&st);
                if let Some(cell) = self.selected(&st, &grid).and_then(|i| grid.cells.get(i)).cloned() {
                    return self.activate(&st, &cell, cx);
                }
            }
            Msg::Key(Cmd::Move(dx, dy)) => {
                let grid = self.grid(&st);
                let from = self.selected(&st, &grid).unwrap_or(0);
                if let Some(to) = ov::step(&grid.cells, from, dx, dy) {
                    self.picked = Some(ov::cell_id(&grid.cells[to]));
                }
            }
            Msg::Key(Cmd::Next) => {
                let grid = self.grid(&st);
                let from = self.selected(&st, &grid).unwrap_or(0);
                if let Some(to) = ov::next(&grid.cells, from) {
                    self.picked = Some(ov::cell_id(&grid.cells[to]));
                }
            }
            Msg::Tick => {
                if self.open {
                    return self.capture(&st);
                }
            }
            Msg::CapturerReady(cap) => {
                self.capturer_starting = false;
                let available = cap.is_some();
                self.capturer = Some(cap);
                if available && self.open {
                    return self.capture(&st);
                }
            }
            Msg::Captured(epoch, address, size, frame) => {
                self.pending.retain(|a| *a != address);
                let mut evicted: Vec<image_cache::Id> = self.stale_cuts.borrow_mut().drain(..).collect();
                if epoch == self.epoch
                    && let Some(frame) = frame
                {
                    if let Some((_, old)) = self.cuts.borrow_mut().remove(&address) {
                        evicted.push(old.id());
                    }
                    self.thumbs.insert(address, Thumb { frame, size });
                }
                if !evicted.is_empty() {
                    return image_cache::evict(evicted);
                }
            }
            Msg::Desk(desk) => {
                *self.desk.borrow_mut() = desk;
                self.desk_read.set(true);
            }
            Msg::CellEnter(id) => self.hover_cell = Some(id),
            Msg::CellLeave(id) => {
                if self.hover_cell.as_ref() == Some(&id) {
                    self.hover_cell = None;
                }
            }
            Msg::WinEnter(a) => self.hover_win = Some(a),
            Msg::WinLeave(a) => {
                if self.hover_win.as_ref() == Some(&a) {
                    self.hover_win = None;
                }
            }
            Msg::Go(id) | Msg::Peek(id) if find_cell(&self.grid(&st), &id).is_none() => {}
            Msg::Go(id) => {
                let cell = find_cell(&self.grid(&st), &id).cloned().expect("checked");
                return self.go_to(&st, &cell, cx);
            }
            Msg::Peek(id) => {
                let cell = find_cell(&self.grid(&st), &id).cloned().expect("checked");
                return self.peek(&st, &cell, cx);
            }
            Msg::WinClick(address) => {
                let grid = self.grid(&st);
                let Some(c) = st.clients.iter().find(|c| c.address == address) else { return Task::none() };
                let special = cell_of(&grid, c).is_some_and(|cell| cell.kind == Kind::Special);
                cx.close();
                // A special workspace shown on another monitor stays there:
                // the plain focus would pull it to the focused one.
                return run(async move {
                    if special { ov::bring_window(&address).await } else { ov::focus_window(&address).await }
                });
            }
            Msg::WinClose(address) => return run(async move { ov::close_window(&address).await }),
            Msg::Link(col, edge) => {
                return cosmic::task::future(async move {
                    ov::toggle_link(col, edge).await;
                    Msg::Desk(ov::desk().await)
                });
            }
            Msg::EvictClosed => {
                let ids = std::mem::take(&mut self.evict_ids);
                return image_cache::evict(ids);
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let st = &shared.hypr;
        let look = &shared.look;
        let grid = self.grid(st);
        let selected = self.selected(st, &grid);
        let specials_on = ov::special_on(st);
        let focused_monitor = st.monitors.iter().find(|m| m.focused).map(|m| m.name.clone()).unwrap_or_default();
        let hovered_cell = self.hover_cell.as_ref().and_then(|id| grid.cells.iter().position(|c| ov::cell_id(c) == *id));
        let desk = self.desk();
        let input = self.input(st, &desk);

        let overlay = |a: f32| -> Color {
            if look.dark { Color::from_rgba(1.0, 1.0, 1.0, a) } else { Color::from_rgba(0.0, 0.0, 0.0, a * 0.75) }
        };
        let outline = overlay(0.14);
        let outline_strong = overlay(0.32);
        let faint = Color { a: look.fg_subtle.a * 0.7, ..look.fg_subtle };

        let mut layers: Vec<Element<'a, Msg>> = Vec::new();

        // The columns: one card each, brighter for a linked one on screen,
        // and for the one a click under the pointer would bring on screen.
        let preview_col = hovered_cell.and_then(|i| {
            let cell = &grid.cells[i];
            if !matches!(cell.kind, Kind::Ws | Kind::Home) {
                return None;
            }
            let col = grid.cols.iter().find(|c| c.ids.contains(&cell.id))?;
            let at = col.ids.iter().position(|&n| n == cell.id)?;
            let linked = (at > 0 && ov::edge_linked(&desk, col.index, at - 1)) || ov::edge_linked(&desk, col.index, at);
            (linked && !ov::column_shown(&input, col)).then_some(col.index)
        });
        for col in &grid.cols {
            let current = ov::column_linked(&desk, col.index) && ov::column_shown(&input, col);
            let preview = preview_col == Some(col.index);
            let bg = if current { overlay(0.085) } else if preview { overlay(0.06) } else { overlay(0.03) };
            let edge = if current { outline_strong } else { outline };
            let pad = ov::GAP;
            layers.push(
                pin(plate(col.rect.w + 2.0 * pad, col.rect.h + 2.0 * pad, ov::BOX_ROUND + pad, bg, current || preview, 1.0, edge))
                    .x(col.rect.x - pad)
                    .y(col.rect.y - pad)
                    .into(),
            );
        }

        // Row labels: the monitor's glyph or short name and its size; the
        // special row's name, lit while it has the focus.
        for label in &grid.labels {
            let el: Element<'a, Msg> = if label.special {
                let here = specials_on.get(&focused_monitor).is_some_and(|s| s == ov::SPECIAL);
                column![text("special").size(lume_ui::text::px(12.0)).class(cosmic::style::Text::Color(if here { look.fg } else { look.fg_subtle }))]
                    .align_x(Alignment::Center)
                    .into()
            } else {
                let Some(m) = label.monitor.as_ref().and_then(|n| st.monitors.iter().find(|m| m.name == *n)) else { continue };
                let here = m.name == focused_monitor;
                let (glyph, small) = ov::monitor_icon(m);
                let name = ov::monitor_label(m);
                let (w, h) = m.logical_size();
                let mut col = column![].spacing(2).align_x(Alignment::Center);
                if !glyph.is_empty() {
                    let size = if small { 16.0 } else { 18.0 };
                    col = col.push(glyph_el(&glyph, size, if here { look.accent } else { look.fg_subtle }));
                }
                if !name.is_empty() {
                    col = col.push(text(name).size(lume_ui::text::px(12.0)).class(cosmic::style::Text::Color(if here { look.fg } else { look.fg_subtle })));
                }
                col = col.push(text(format!("{}×{}", w.round(), h.round())).size(lume_ui::text::px(10.0)).class(cosmic::style::Text::Color(faint)));
                col.into()
            };
            let r = label.rect;
            layers.push(pin(container(el).center_x(r.w).center_y(r.h)).x(r.x).y(r.y).into());
        }

        // The boxes, under the windows: their fill and what an empty one
        // says; each takes clicks over its hit area.
        let occupied = |key: &CellKey| st.clients.iter().any(|c| c.mapped && ws_key(c) == *key);
        for (i, cell) in grid.cells.iter().enumerate() {
            let id = ov::cell_id(cell);
            let lit = hovered_cell == Some(i) || self.picked.as_ref() == Some(&id);
            let fill = if lit {
                look.button_hover
            } else if cell.kind == Kind::Add {
                Color::TRANSPARENT
            } else if occupied(&cell.key) {
                overlay(0.045)
            } else {
                look.button
            };
            let r = cell.rect;
            let empty = cell.kind == Kind::Home || (cell.kind == Kind::Special && !cell.exists);
            let inside: Element<'a, Msg> = if empty {
                text(if cell.kind == Kind::Home { "free" } else { "empty" })
                    .size(lume_ui::text::px(12.0))
                    .class(cosmic::style::Text::Color(if lit { look.fg_subtle } else { faint }))
                    .into()
            } else if cell.kind == Kind::Add {
                glyph_el("add_2", 18.0, if lit { look.fg } else { faint })
            } else {
                widget::Space::new().into()
            };
            let body = container(inside)
                .center_x(r.w)
                .center_y(r.h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(fill.into()),
                    border: Border { radius: ov::box_radius(r.w, r.h).into(), ..Default::default() },
                    ..Default::default()
                })));
            layers.push(pin(body).x(r.x).y(r.y).into());
            let hit = cell.hit;
            layers.push(
                pin(mouse_area(widget::Space::new().width(hit.w).height(hit.h))
                    .on_release(Msg::Go(id.clone()))
                    .on_right_press(Msg::Peek(id.clone()))
                    .on_enter(Msg::CellEnter(id.clone()))
                    .on_exit(Msg::CellLeave(id)))
                .x(hit.x)
                .y(hit.y)
                .into(),
            );
        }

        // The windows, each cut to its box: tiled ones first, floating ones
        // over them.
        let mut wins: Vec<(&Client, &Cell)> =
            st.clients.iter().filter(|c| c.mapped).filter_map(|c| cell_of(&grid, c).map(|cell| (c, cell))).collect();
        wins.sort_by_key(|(c, _)| c.floating);
        for (c, cell) in wins {
            if let Some(el) = self.window_el(st, c, cell, look, outline_strong) {
                layers.push(el);
            }
        }

        // Each box's edge, over its windows: accent for the focused one
        // (2 px) and the ones on screen elsewhere; a lighter ring and a faint
        // wash under the pointer; a halo just outside the box the keys picked.
        for (i, cell) in grid.cells.iter().enumerate() {
            let focused = ov::focused_box(st, cell);
            let on_screen = ov::shown_box(st, cell);
            let hovered = hovered_cell == Some(i);
            let picked = self.picked.as_ref().is_some_and(|id| *id == ov::cell_id(cell));
            let r = cell.rect;
            let radius = ov::box_radius(r.w, r.h);
            let wash = if hovered { overlay(0.05) } else { Color::TRANSPARENT };
            let edge = if focused || on_screen { look.accent } else if hovered { look.fg_subtle } else { outline };
            layers.push(pin(plate(r.w, r.h, radius, wash, true, if focused { 2.0 } else { 1.0 }, edge)).x(r.x).y(r.y).into());
            if picked || selected == Some(i) && self.picked.is_some() {
                let halo = Color { a: 0.85, ..look.fg };
                layers.push(pin(plate(r.w + 8.0, r.h + 8.0, radius + 4.0, Color::TRANSPARENT, true, 2.0, halo)).x(r.x - 4.0).y(r.y - 4.0).into());
            }
        }

        // The links, in the gaps between a column's boxes.
        for link in &grid.links {
            let Some(col) = grid.cols.get(link.col) else { continue };
            let linked = ov::edge_linked(&desk, link.col, link.edge);
            let bg = if linked { overlay(0.16) } else { Color::TRANSPARENT };
            let hover = if linked { overlay(0.24) } else { overlay(0.09) };
            let press = overlay(0.17);
            let glyph = glyph_el(if linked { "link" } else { "link_off" }, 18.0, if linked { look.accent } else { faint });
            let button = widget::button::custom(container(glyph).center_x(26.0).center_y(26.0))
                .padding(0)
                .on_press(Msg::Link(link.col, link.edge))
                .class(cosmic::theme::Button::Custom {
                    active: Box::new(move |_, _| round_button(bg)),
                    disabled: Box::new(move |_| round_button(bg)),
                    hovered: Box::new(move |_, _| round_button(hover)),
                    pressed: Box::new(move |_, _| round_button(press)),
                });
            layers.push(pin(button).x(col.rect.x + col.rect.w / 2.0 - 13.0).y(link.y - 13.0).into());
        }

        // Each box's number (a special workspace's name), over the windows.
        for cell in &grid.cells {
            if cell.kind == Kind::Add {
                continue;
            }
            let focused = ov::focused_box(st, cell);
            let on_screen = ov::shown_box(st, cell);
            let dim = cell.kind == Kind::Home || (cell.kind == Kind::Special && !cell.exists);
            let ink = if focused { look.fg_on_accent } else if on_screen { look.accent } else if dim { faint } else { look.fg };
            let bg = if focused {
                look.accent
            } else if dim {
                Color::TRANSPARENT
            } else {
                Color { a: 0.85, ..look.card.bg }
            };
            let label = match &cell.key {
                CellKey::Special(name) => name.trim_start_matches("special:").to_string(),
                _ => cell.id.to_string(),
            };
            let accent = look.accent;
            let badge = container(text(label).size(lume_ui::text::px(10.0)).class(cosmic::style::Text::Color(ink)))
                .padding([0, 4])
                .height(16.0)
                .width(Length::Shrink)
                .center_y(16.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bg.into()),
                    border: Border { radius: 8.0.into(), width: if on_screen { 1.0 } else { 0.0 }, color: accent },
                    ..Default::default()
                })));
            layers.push(pin(container(badge).width(Length::Shrink)).x(cell.rect.x + ov::GAP).y(cell.rect.y + ov::GAP).into());
        }

        let grid_el = stack(layers).width(grid.width).height(grid.height);
        container(grid_el).padding(PAD).width(Length::Fill).center_x(Length::Fill).into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return if self.evict_ids.is_empty() {
                Subscription::none()
            } else {
                cosmic::iced::time::every(EVICT_AFTER_CLOSE).map(|_| Msg::EvictClosed)
            };
        }
        let keys = event::listen_with(decode_key).map(Msg::Key);
        if self.capturer.as_ref().is_some_and(Option::is_some) {
            Subscription::batch([keys, cosmic::iced::time::every(TICK).map(|_| Msg::Tick)])
        } else {
            keys
        }
    }
}

impl Overview {
    /// One window in its box (OverviewWindow.qml): placed as on its
    /// monitor's work area at the box's scale, cut to the box (its corner
    /// curve where it reaches one), its capture or its icon, and an outline.
    fn window_el<'a>(&'a self, st: &hypr::State, c: &Client, cell: &Cell, look: &Look, stroke: Color) -> Option<Element<'a, Msg>> {
        let box_mon = st.monitors.iter().find(|m| m.name == cell.monitor)?;
        // The monitor its geometry is laid out on: the one under its centre,
        // else its box's.
        let (cx_, cy_) = (c.at[0] as f32 + c.size[0] as f32 / 2.0, c.at[1] as f32 + c.size[1] as f32 / 2.0);
        let laid = st
            .monitors
            .iter()
            .find(|m| {
                let (w, h) = m.logical_size();
                cx_ >= m.x as f32 && cx_ < m.x as f32 + w && cy_ >= m.y as f32 && cy_ < m.y as f32 + h
            })
            .filter(|m| m.name == box_mon.name)
            .unwrap_or(box_mon);
        let src = ov::work_area(laid);
        let r = cell.rect;
        let (kx, ky) = (r.w / src.w, r.h / src.h);
        let ex = r.x + (c.at[0] as f32 - laid.x as f32 - src.x) * kx;
        let ey = r.y + (c.at[1] as f32 - laid.y as f32 - src.y) * ky;
        let (x, y) = (ex.round(), ey.round());
        let w = ((ex + c.size[0] as f32 * kx).round() - x).max(10.0);
        let h = ((ey + c.size[1] as f32 * ky).round() - y).max(10.0);
        let win = Rect { x, y, w, h };
        let vis = intersect(win, r)?;

        let box_r = ov::box_radius(r.w, r.h);
        let own_r = WIN_RADIUS.min(w / 2.0).min(h / 2.0);
        let near = |a: f32, b: f32| (a - b).abs() < 1.0;
        let corner = |own: bool, at_box: bool| {
            if at_box { box_r.max(if own { own_r } else { 0.0 }) } else if own { own_r } else { 0.0 }
        };
        let radius = Radius {
            top_left: corner(win.x >= r.x && win.y >= r.y, near(vis.x, r.x) && near(vis.y, r.y)),
            top_right: corner(win.x + win.w <= r.x + r.w && win.y >= r.y, near(vis.x + vis.w, r.x + r.w) && near(vis.y, r.y)),
            bottom_right: corner(
                win.x + win.w <= r.x + r.w && win.y + win.h <= r.y + r.h,
                near(vis.x + vis.w, r.x + r.w) && near(vis.y + vis.h, r.y + r.h),
            ),
            bottom_left: corner(win.x >= r.x && win.y + win.h <= r.y + r.h, near(vis.x, r.x) && near(vis.y + vis.h, r.y + r.h)),
        };

        let hovered = self.hover_win.as_deref() == Some(c.address.as_str());
        let icon = self.icon(&c.class);
        let backing = look.button_hover;
        let picture: Element<'a, Msg> = match self.thumbs.get(&c.address).and_then(|t| self.cut(&c.address, &t.frame, win, vis)) {
            Some(handle) => {
                let small: Element<'a, Msg> = if vis.w > 70.0 && vis.h > 50.0 {
                    icon_el(icon.as_ref(), 18.0)
                } else {
                    widget::Space::new().into()
                };
                stack![
                    image(handle).width(vis.w).height(vis.h).content_fit(ContentFit::Fill).border_radius(radius),
                    container(small).width(vis.w).height(vis.h).padding(8).align_bottom(vis.h).align_left(vis.w),
                ]
                .into()
            }
            None => container(icon_el(icon.as_ref(), 48f32.min(w.min(h) * 0.45)))
                .center_x(vis.w)
                .center_y(vis.h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(backing.into()),
                    border: Border { radius, ..Default::default() },
                    ..Default::default()
                })))
                .into(),
        };
        let edge = if hovered { look.accent } else { stroke };
        let outline = container(widget::Space::new().width(vis.w).height(vis.h)).class(cosmic::style::Container::Custom(Box::new(
            move |_| container::Style {
                border: Border { radius, width: if hovered { 2.0 } else { 1.0 }, color: edge },
                ..Default::default()
            },
        )));
        let a = c.address.clone();
        let body = mouse_area(stack![picture, outline])
            .on_release(Msg::WinClick(a.clone()))
            .on_middle_press(Msg::WinClose(a.clone()))
            .on_right_press(Msg::Peek(ov::cell_id(cell)))
            .on_enter(Msg::WinEnter(a.clone()))
            .on_exit(Msg::WinLeave(a));
        Some(pin(body).x(vis.x).y(vis.y).into())
    }

    /// The part of a capture inside `vis` (the window's rect cut to its box),
    /// kept until the cut or the capture changes.
    fn cut(&self, address: &str, frame: &Frame, win: Rect, vis: Rect) -> Option<image::Handle> {
        let (fw, fh) = (frame.width as f32, frame.height as f32);
        let x0 = (((vis.x - win.x) / win.w) * fw).floor().max(0.0) as u32;
        let y0 = (((vis.y - win.y) / win.h) * fh).floor().max(0.0) as u32;
        let x1 = ((((vis.x + vis.w - win.x) / win.w) * fw).ceil() as u32).min(frame.width);
        let y1 = ((((vis.y + vis.h - win.y) / win.h) * fh).ceil() as u32).min(frame.height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let key = [x0, y0, x1, y1];
        if let Some((k, h)) = self.cuts.borrow().get(address)
            && *k == key
        {
            return Some(h.clone());
        }
        let handle = if key == [0, 0, frame.width, frame.height] {
            image::Handle::from_rgba(frame.width, frame.height, Arc::unwrap_or_clone(frame.rgba.clone()))
        } else {
            let (w, h) = (x1 - x0, y1 - y0);
            let stride = frame.width as usize * 4;
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for row in y0..y1 {
                let start = row as usize * stride + x0 as usize * 4;
                out.extend_from_slice(&frame.rgba[start..start + w as usize * 4]);
            }
            image::Handle::from_rgba(w, h, out)
        };
        if let Some((_, old)) = self.cuts.borrow_mut().insert(address.to_string(), (key, handle.clone())) {
            self.stale_cuts.borrow_mut().push(old.id());
        }
        Some(handle)
    }
}

/// What a screen leaves for the grid (Overview.qml `availableWidth/Height`).
fn avail(screen: &Screen) -> (f32, f32) {
    let bar = if screen.bar { BAR_H } else { 0.0 };
    (screen.width - 2.0 * (MARGIN + PAD) - AIR, screen.height - 2.0 * (MARGIN + PAD) - bar - AIR)
}

/// A rounded plate: a fill and, when `bordered`, an edge.
fn plate<'a>(w: f32, h: f32, radius: f32, bg: Color, bordered: bool, width: f32, edge: Color) -> Element<'a, Msg> {
    container(widget::Space::new().width(w).height(h))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: (bg.a > 0.0).then(|| bg.into()),
            border: Border { radius: radius.into(), width: if bordered { width } else { 0.0 }, color: edge },
            ..Default::default()
        })))
        .into()
}

fn round_button(bg: Color) -> cosmic::widget::button::Style {
    cosmic::widget::button::Style {
        background: (bg.a > 0.0).then(|| bg.into()),
        border_radius: 13.0.into(),
        ..Default::default()
    }
}

fn glyph_el<'a>(name: &str, size: f32, color: Color) -> Element<'a, Msg> {
    svg(symbols::get(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

fn icon_el<'a>(icon: Option<&AppIcon>, size: f32) -> Element<'a, Msg> {
    match icon {
        Some(AppIcon::Svg(h)) => svg(h.clone()).width(size).height(size).into(),
        Some(AppIcon::Raster(h)) => image(h.clone()).width(size).height(size).content_fit(ContentFit::Contain).into(),
        None => widget::Space::new().width(size).height(size).into(),
    }
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    (x1 - x0 >= 1.0 && y1 - y0 >= 1.0).then_some(Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
}

/// A window's workspace as a box's key: its number, or a special
/// workspace's name.
fn ws_key(c: &Client) -> CellKey {
    if c.workspace.id > 0 {
        CellKey::Num(c.workspace.id)
    } else if c.workspace.name.starts_with("special:") {
        CellKey::Special(c.workspace.name.clone())
    } else {
        CellKey::None
    }
}

/// The box a window is drawn in (workspaces and the special one).
fn cell_of<'g>(grid: &'g Grid, c: &Client) -> Option<&'g Cell> {
    let key = ws_key(c);
    grid.cells.iter().find(|cell| matches!(cell.kind, Kind::Ws | Kind::Special) && cell.key == key)
}

fn find_cell<'g>(grid: &'g Grid, id: &str) -> Option<&'g Cell> {
    grid.cells.iter().find(|c| ov::cell_id(c) == id)
}

fn special_name(cell: &Cell) -> String {
    match &cell.key {
        CellKey::Special(n) => n.clone(),
        _ => ov::SPECIAL.to_string(),
    }
}

fn same_size(a: [i32; 2], b: [i32; 2]) -> bool {
    (a[0] - b[0]).abs() <= 2 && (a[1] - b[1]).abs() <= 2
}

fn decode_key(event: Event, _status: event::Status, _id: window::Id) -> Option<Cmd> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else { return None };
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    match key {
        Key::Named(Named::ArrowDown) => Some(Cmd::Move(0, 1)),
        Key::Named(Named::ArrowUp) => Some(Cmd::Move(0, -1)),
        Key::Named(Named::ArrowLeft) => Some(Cmd::Move(-1, 0)),
        Key::Named(Named::ArrowRight) => Some(Cmd::Move(1, 0)),
        Key::Named(Named::Tab) => Some(Cmd::Next),
        Key::Named(Named::Enter) => Some(Cmd::Enter),
        Key::Named(Named::Escape) => Some(Cmd::Close),
        _ => None,
    }
}

/// The desk's columns and links now, over Hyprland's socket (no fork):
/// read as the card opens, its width depends on them. A local socket answers
/// in well under a millisecond; it is given 150 ms at most.
fn desk_now() -> Desk {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let read = || -> std::io::Result<String> {
        let mut s = std::os::unix::net::UnixStream::connect(format!("{runtime}/hypr/{sig}/.socket.sock"))?;
        s.set_read_timeout(Some(Duration::from_millis(150)))?;
        s.set_write_timeout(Some(Duration::from_millis(150)))?;
        s.write_all(ov::DESK_REQUEST.as_bytes())?;
        let mut out = String::new();
        s.read_to_string(&mut out)?;
        Ok(out)
    };
    read().map(|raw| ov::parse_desk(&raw)).unwrap_or_else(|_| ov::parse_desk("null"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_overview_skips_late_capture_and_collects_evict_ids() {
        let st = hypr::State {
            monitors: vec![hypr::Monitor {
                id: 0,
                name: "DP-1".into(),
                width: 1920,
                height: 1080,
                scale: 1.0,
                focused: true,
                ..Default::default()
            }],
            clients: vec![hypr::Client {
                address: "0x1".into(),
                class: "foot".into(),
                mapped: true,
                monitor: 0,
                workspace: hypr::WorkspaceRef { id: 1, name: "1".into() },
                size: [800, 600],
                ..Default::default()
            }],
            ..Default::default()
        };

        let mut ov = Overview::default();
        ov.open = true;
        ov.screen = "DP-1".into();
        ov.avail = (1800.0, 960.0);

        // While open, capture starts lazy capturer initialization.
        let _ = ov.capture(&st);
        assert!(ov.capturer_starting);

        // Simulate a cached cut before closing.
        let h = image::Handle::from_rgba(4, 4, vec![0; 64]);
        let expected_id = h.id();
        ov.cuts.borrow_mut().insert("0x1".into(), ([0, 0, 4, 4], h));

        // Closing before CapturerReady clears open and queues eviction ids.
        ov.on_close();
        assert!(!ov.open);
        assert_eq!(ov.evict_ids, vec![expected_id]);

        // Late CapturerReady / capture after close must not start any capture.
        ov.capturer_starting = false;
        let _ = ov.capture(&st);
        assert!(!ov.capturer_starting, "closed overview must not restart capture");
        assert!(ov.pending.is_empty(), "closed overview must not enqueue captures");
    }
}
