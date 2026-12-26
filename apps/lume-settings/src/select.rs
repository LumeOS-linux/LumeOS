//! Native LumeOS Inline Pop-Up Dropdown backed by a real Wayland `xdg_popup`:
//! - Closed: borderless inline option label + 22 px soft circular `⌃⌄` button.
//! - Open: dedicated Wayland `xdg_popup` (`grab: true`) with fixed 224 px width,
//!   16 px rounded corners, crisp macOS 1 px outer border, frosted translucent
//!   glass blurred live by Hyprland (`decoration:blur:popups = true`), leading
//!   `✓` checkmark column, smooth wheel scrolling, and full keyboard navigation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell};
use cosmic::iced::font::Weight;
use cosmic::iced::mouse;
use cosmic::iced::platform_specific::runtime::wayland::popup::{SctkPopupSettings, SctkPositioner};
use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Length, Limits, Padding, Rectangle, Size, window,
};
use cosmic::widget;
use lume_ui::shell::fast_wheel::fast_wheel;
use tokio::sync::mpsc;

use crate::look::Look;
use crate::widgets::{nevoa, plain, text as styled_text};

const MENU_PAD: f32 = 5.0;
const ROW_H: f32 = crate::widgets::ROW_CTL_H;
const ROW_GAP: f32 = 1.0;
const MENU_RADIUS: f32 = 13.0;
const ROW_RADIUS: f32 = 8.0;

/// From the field to its menu.
const FIELD_GAP: f32 = 6.0;

/// The room a menu's popup has around it for its shadow.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Room {
    top: f32,
    side: f32,
    bottom: f32,
}

/// The menu's measures: the menus' own in the new look, those above today.
struct Menu {
    pad: f32,
    row_h: f32,
    gap: f32,
    radius: f32,
    row_radius: f32,
}

impl Menu {
    fn now() -> Menu {
        if nevoa() {
            let t = lume_ui::tokens::now();
            Menu { pad: t.menu.card_pad, row_h: t.menu.tall_row_h, gap: 0.0, radius: t.menu.card_radius, row_radius: t.menu.highlight_radius }
        } else {
            Menu { pad: MENU_PAD, row_h: ROW_H, gap: ROW_GAP, radius: MENU_RADIUS, row_radius: ROW_RADIUS }
        }
    }

    /// Today's popup has none.
    fn room() -> Room {
        if !nevoa() {
            return Room { top: 0.0, side: 0.0, bottom: 0.0 };
        }
        let t = &lume_ui::tokens::now().sheet;
        Room { top: (t.shadow_blur - t.shadow_y).max(0.0).ceil(), side: t.shadow_blur.ceil(), bottom: (t.shadow_blur + t.shadow_y).ceil() }
    }

    /// `count` rows and the gaps between them.
    fn rows_h(&self, count: usize) -> f32 {
        if count == 0 { 0.0 } else { count as f32 * (self.row_h + self.gap) - self.gap }
    }

    /// The whole menu, which scrolls past [`MAX_MENU_H`].
    fn height(&self, count: usize) -> f32 {
        (self.rows_h(count.max(1)) + 2.0 * self.pad).min(MAX_MENU_H)
    }
}

const CHECK_COL_W: f32 = 14.0;
/// Uniform fixed width for every dropdown popup regardless of option text.
const MENU_W: f32 = 224.0;
const MAX_MENU_H: f32 = 320.0;
const TRIGGER_FONT_SIZE: f32 = crate::widgets::FONT_CTL;
const FONT_SIZE: f32 = crate::widgets::FONT_ROW;
const TYPEAHEAD_TIMEOUT: Duration = Duration::from_millis(700);
/// The second click of a double one on the field comes within this.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

const CHEVRON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="11" height="12" viewBox="0 0 12 14" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 5.2L6 2.4L8.8 5.2"/><path d="M3.2 8.8L6 11.6L8.8 8.8"/></svg>"##;
const CHECK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 6.4L4.7 9L10 3.2"/></svg>"##;

static NEXT_SELECT_ID: AtomicU64 = AtomicU64::new(1);
static ACTIVE_SELECT_ID: AtomicU64 = AtomicU64::new(0);
static OPEN_TX: OnceLock<Mutex<Option<mpsc::UnboundedSender<OpenRequest>>>> = OnceLock::new();
static RESULTS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();

/// Marks which `LumeSelect` trigger currently owns the open popup (0 = none),
/// so its circular chevron well highlights in accent blue matching `.lume-select.open`.
pub fn set_active_select(select_id: Option<u64>) {
    ACTIVE_SELECT_ID.store(select_id.unwrap_or(0), Ordering::Relaxed);
}

#[derive(Debug, Clone)]
pub struct OpenRequest {
    pub select_id: u64,
    pub trigger: Rectangle,
    pub labels: Vec<String>,
    pub selected: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct PopupState {
    pub id: window::Id,
    pub scroll_id: widget::Id,
    pub select_id: u64,
    pub labels: Vec<String>,
    pub selected: Option<usize>,
    pub hovered: Option<usize>,
    pub typeahead: String,
    pub typeahead_at: Option<Instant>,
    /// Its material (`lume_ui::tone::popup_opacity`), asked for as it opens:
    /// the answer may take a while, and drawing does not wait for it.
    pub opacity: Option<f32>,
    opened: Instant,
}

impl PopupState {
    pub fn new(id: window::Id, req: OpenRequest) -> Self {
        Self {
            id,
            scroll_id: widget::Id::unique(),
            select_id: req.select_id,
            labels: req.labels,
            selected: req.selected,
            hovered: req.selected,
            typeahead: String::new(),
            typeahead_at: None,
            opacity: None,
            opened: Instant::now(),
        }
    }

    /// The middle of the menu's first row, in its popup, and a place between
    /// the menu's edge and that row.
    #[cfg(test)]
    pub(crate) fn first_row_and_edge() -> [cosmic::iced::Point; 2] {
        let (menu, room) = (Menu::now(), Menu::room());
        let x = room.side + MENU_W / 2.0;
        [menu.pad + menu.row_h / 2.0, menu.pad / 2.0].map(|y| cosmic::iced::Point::new(x, room.top + y))
    }

    /// Whether a click on a row picks it. The new look's list may be over its
    /// field, where the second click of a double one would pick what is there.
    pub fn takes_clicks(&self, now: Instant) -> bool {
        !nevoa() || now.saturating_duration_since(self.opened) > DOUBLE_CLICK
    }

    /// Computes the vertical scroll offset that brings `index` cleanly into the
    /// visible popup viewport (centered when possible).
    pub fn scroll_offset_for(&self, index: usize) -> f32 {
        scroll_offset_for(index, self.labels.len())
    }

    /// macOS-style type-ahead jump: typing a prefix matches the first option
    /// starting with that prefix (case-insensitive); repeating the same single
    /// letter cycles through every option starting with that letter.
    pub fn type_char(&mut self, text: &str, now: Instant) -> Option<usize> {
        let lower = text.to_lowercase();
        if lower.is_empty() || self.labels.is_empty() {
            return None;
        }
        let expired = self.typeahead_at.is_none_or(|t| now.saturating_duration_since(t) > TYPEAHEAD_TIMEOUT);
        if expired {
            self.typeahead.clear();
        }
        self.typeahead_at = Some(now);

        let n = self.labels.len();
        let current = self.hovered.or(self.selected);
        let matches_prefix = |idx: usize, prefix: &str| self.labels[idx].to_lowercase().starts_with(prefix);

        // Repeating the same single character cycles through all items with that initial.
        if self.typeahead == lower && lower.chars().count() == 1 {
            let start = current.map_or(0, |i| (i + 1) % n);
            for step in 0..n {
                let idx = (start + step) % n;
                if matches_prefix(idx, &lower) {
                    self.hovered = Some(idx);
                    return Some(idx);
                }
            }
            return None;
        }

        // Try extending the multi-character prefix first.
        let mut candidate = self.typeahead.clone();
        candidate.push_str(&lower);
        if let Some(idx) = (0..n).find(|&i| matches_prefix(i, &candidate)) {
            self.typeahead = candidate;
            self.hovered = Some(idx);
            return Some(idx);
        }

        // Fall back to starting a fresh prefix with the newly typed character.
        self.typeahead = lower;
        let start = current.map_or(0, |i| (i + 1) % n);
        for step in 0..n {
            let idx = (start + step) % n;
            if matches_prefix(idx, &self.typeahead) {
                self.hovered = Some(idx);
                return Some(idx);
            }
        }
        None
    }

    pub fn backspace_typeahead(&mut self) {
        self.typeahead.pop();
        if self.typeahead.is_empty() {
            self.typeahead_at = None;
        }
    }
}

/// Vertical scroll offset that centers `index` inside the scrollable menu.
pub fn scroll_offset_for(index: usize, count: usize) -> f32 {
    let menu = Menu::now();
    let inner_h = (MAX_MENU_H - 2.0 * menu.pad).max(menu.row_h);
    let max_scroll = (menu.rows_h(count) - inner_h).max(0.0);
    let row_y = index as f32 * (menu.row_h + menu.gap);
    (row_y - inner_h / 2.0 + menu.row_h / 2.0).clamp(0.0, max_scroll)
}

/// Subscription stream delivering dropdown open requests to the app root.
pub fn requests() -> impl cosmic::iced::futures::Stream<Item = OpenRequest> {
    cosmic::iced::stream::channel(8, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let (tx, mut rx) = mpsc::unbounded_channel();
        {
            let slot = OPEN_TX.get_or_init(|| Mutex::new(None));
            *slot.lock().unwrap() = Some(tx);
        }
        while let Some(req) = rx.recv().await {
            if out.send(req).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

fn send_open(req: OpenRequest) {
    if let Some(slot) = OPEN_TX.get()
        && let Ok(guard) = slot.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(req);
    }
}

/// Records the chosen option index for `select_id` so its trigger widget
/// publishes the page's typed message on the next update cycle.
pub fn put_result(select_id: u64, index: usize) {
    let map = RESULTS.get_or_init(|| Mutex::new(HashMap::new()));
    map.lock().unwrap().insert(select_id, index);
}

fn take_result(select_id: u64) -> Option<usize> {
    let map = RESULTS.get()?;
    map.lock().ok()?.remove(&select_id)
}

/// Builds Wayland `SctkPopupSettings` anchoring the blurred `xdg_popup` cleanly
/// 6 px below and right-aligned with the trigger (`docs/dropdown-lume.html`).
pub fn popup_settings(parent: window::Id, popup_id: window::Id, req: &OpenRequest) -> SctkPopupSettings {
    let room = Menu::room();
    let h = Menu::now().height(req.labels.len()).round() + room.top + room.bottom;
    let w = MENU_W.round() + 2.0 * room.side;

    let x = req.trigger.x.round() as i32;
    let y = req.trigger.y.round() as i32;
    let tw = req.trigger.width.max(1.0).round() as i32;
    let th = req.trigger.height.max(1.0).round() as i32;

    use cosmic::cctk::sctk::reexports::protocols::xdg::shell::client::xdg_positioner::{
        Anchor, Gravity,
    };
    // The new look's popup has a room for the shadow, not the same over the
    // menu as under it, and is not told which way it opened. So it does not
    // turn over near the screen's end: it slides up until it and the shadow
    // fit, over its field if there is no other place, as a pop-up menu does.
    let (offset, constraint_adjustment) = if nevoa() {
        ((room.side as i32, (FIELD_GAP - room.top) as i32), 3)
    } else {
        ((0, FIELD_GAP as i32), 15)
    };
    let positioner = SctkPositioner {
        size: Some((w as u32, h as u32)),
        size_limits: Limits::NONE.min_width(w).max_width(w).min_height(h).max_height(h),
        anchor_rect: Rectangle { x, y, width: tw, height: th },
        anchor: Anchor::BottomRight,
        gravity: Gravity::BottomLeft,
        offset,
        // xdg_positioner::ConstraintAdjustment: 3 is Slide X/Y, 15 those and Flip X/Y.
        constraint_adjustment,
        reactive: true,
    };

    SctkPopupSettings {
        parent,
        id: popup_id,
        positioner,
        parent_size: None,
        grab: true,
        close_with_children: false,
        input_zone: None,
    }
}

/// Renders the dedicated Wayland `xdg_popup` surface matching `docs/dropdown-lume.html`
/// (`Circular` chevron well + `Hover Sutil` soft frosted veil, 13 px menu radius,
/// 5 px padding, 30 px rows, 8 px radius, unified frosted glass transparency).
pub fn popup_view<'a, M: Clone + 'static>(
    state: &'a PopupState,
    look: &Look,
    shell_opacity: f32,
    blur_enabled: bool,
    popup_opacity: Option<f32>,
    on_hover: impl Fn(Option<usize>) -> M + 'a,
    on_pick: impl Fn(usize) -> M + 'a,
    on_close: M,
) -> Element<'a, M> {
    if nevoa() {
        use lume_ui::shell::menu::{item, menu};
        // On the popups' material, at the theme's tone, where there is one.
        let p = look.palette.with_popup_material(popup_opacity);
        let p = if popup_opacity.is_some() { p.popup_look(p.popup_tone()).on_sheet() } else { p };
        let lines = state.labels.iter().enumerate();
        let lines = lines.map(|(i, label)| item(label.as_str(), on_pick(i)).checked(state.selected == Some(i)).into()).collect();
        let list = menu(lines, p)
            .width(Length::Fill)
            .tall()
            .marks_left()
            .scroll(MAX_MENU_H - 2.0 * Menu::now().pad)
            .scroll_id(state.scroll_id.clone())
            .lit(state.hovered);
        let (gone, same) = (on_hover(None), on_hover(state.hovered));
        // A click between the menu's edge and its rows is the menu's, and does
        // nothing; one on the shadow is one outside.
        let list = widget::mouse_area(list.on_pointer(move |i| on_hover(Some(i)))).on_exit(gone).on_press(same);
        let room = Menu::room();
        let list = widget::container(list).padding(Padding { top: room.top, right: room.side, bottom: room.bottom, left: room.side });
        return widget::mouse_area(list).on_press(on_close).into();
    }
    let dark = look.dark;
    // On the popups' material (F70), the card lume-comp works its glass out for.
    let surface = lume_ui::palette::PopupSurface::new(dark, shell_opacity, blur_enabled).under_material(popup_opacity);
    let menu_bg = surface.bg;
    let menu = Menu::now();
    let menu_edge = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.16)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.14)
    };
    // Hover Sutil (`html[data-hover="soft"] .lume-opt:hover` in dropdown-lume.html).
    let row_hover_bg = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.10)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.06)
    };
    let fg = look.fg;

    let mut rows: Vec<Element<'a, M>> = Vec::with_capacity(state.labels.len());
    for (i, label) in state.labels.iter().enumerate() {
        let is_hovered = state.hovered == Some(i);
        let is_selected = state.selected == Some(i);

        let check: Element<'a, M> = if is_selected {
            widget::svg(widget::svg::Handle::from_memory(CHECK_SVG))
                .width(11)
                .height(11)
                .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |_| {
                    cosmic::iced::widget::svg::Style { color: Some(fg) }
                })))
                .into()
        } else {
            widget::Space::new().width(0).height(0).into()
        };

        let label_el = styled_text::<M>(
            label.as_str(),
            FONT_SIZE,
            fg,
            if is_selected { Weight::Medium } else { Weight::Normal },
        )
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));

        let line = widget::row::with_children(vec![
            widget::container(check).width(CHECK_COL_W).center_x(CHECK_COL_W).into(),
            widget::container(label_el).width(Length::Fill).clip(true).into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let plate = widget::container(line)
            .width(Length::Fill)
            .height(menu.row_h)
            .padding(Padding { top: 0.0, right: 10.0, bottom: 0.0, left: 8.0 })
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: is_hovered.then_some(Background::Color(row_hover_bg)),
                    border: Border { radius: menu.row_radius.into(), ..Default::default() },
                    ..Default::default()
                }
            })));

        rows.push(
            widget::mouse_area(plate)
                .interaction(mouse::Interaction::Pointer)
                .on_enter(on_hover(Some(i)))
                .on_press(on_pick(i))
                .into(),
        );
    }

    let list_col: Element<'a, M> = widget::column::with_children(rows)
        .spacing(menu.gap)
        .width(Length::Fill)
        .into();
    let body: Element<'a, M> = if menu.rows_h(state.labels.len()) + 2.0 * menu.pad > MAX_MENU_H {
        fast_wheel(list_col).id(state.scroll_id.clone()).height(Length::Fill).into()
    } else {
        list_col
    };

    let inner = widget::container(body)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(menu.pad)
        .clip(true);

    widget::mouse_area(
        widget::container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(menu_bg)),
                    text_color: Some(fg),
                    border: Border { radius: menu.radius.into(), width: 1.0, color: menu_edge },
                    ..Default::default()
                }
            }))),
    )
    .on_exit(on_hover(None))
    .into()
}

pub fn lume_select<'a, S, M>(
    options: &'a [S],
    icons: Option<&'a [widget::icon::Handle]>,
    selected: Option<usize>,
    on_select: impl Fn(usize) -> M + 'static,
    look: &Look,
) -> Element<'a, M>
where
    S: AsRef<str> + 'a,
    M: Clone + 'static,
{
    let labels: Vec<String> = options.iter().map(|s| s.as_ref().to_string()).collect();
    let current_label = selected
        .and_then(|i| labels.get(i))
        .map(String::as_str)
        .unwrap_or(if icons.is_some() { "" } else { "—" });

    if nevoa() {
        // The message is only what makes the field one that can be pressed:
        // `LumeSelect` takes the press before it.
        let press = || on_select(selected.unwrap_or(0));
        let field = |open: bool| -> Element<'a, M> {
            let says = current_label.to_string();
            let icon = icons.and_then(|icons| selected.and_then(|i| icons.get(i).cloned()));
            let icon = icon.map(|icon| widget::icon(icon).size(18).into());
            lume_ui::shell::select::with_icon(icon, says, open, Some(press()), Length::Shrink, look.palette)
        };
        let (trigger, open) = (field(false), Some(field(true)));
        return Element::new(LumeSelect { trigger, open, labels, selected, on_select: Box::new(on_select), look: *look, #[cfg(feature = "a11y")] id: widget::Id::unique() });
    }

    let mut trigger_parts: Vec<Element<'a, M>> = Vec::with_capacity(3);
    if let Some(ic_slice) = icons {
        let icon_handle = selected
            .and_then(|i| ic_slice.get(i).cloned())
            .unwrap_or_else(|| crate::icons::app_icon("application-x-executable"));
        trigger_parts.push(widget::icon(icon_handle).size(18).into());
    }
    if !current_label.is_empty() {
        trigger_parts.push(
            styled_text::<M>(current_label.to_string(), TRIGGER_FONT_SIZE, look.fg, Weight::Medium)
                .wrapping(Wrapping::None)
                .into(),
        );
    }
    trigger_parts.push(caret(look, 1.0));

    let trigger: Element<'a, M> = widget::container(
        widget::row::with_children(trigger_parts)
            .spacing(8)
            .align_y(Alignment::Center),
    )
    .height(crate::widgets::ROW_CTL_H)
    .padding(Padding { top: 3.0, right: 3.0, bottom: 3.0, left: 10.0 })
    .align_y(Alignment::Center)
    .into();

    Element::new(LumeSelect {
        trigger,
        open: None,
        labels,
        selected,
        on_select: Box::new(on_select),
        look: *look,
        #[cfg(feature = "a11y")]
        id: widget::Id::unique(),
    })
}

/// The LumeOS inline pop-up badge (`docs/dropdown-lume.html` Circular variant):
/// 22×22 circular well with subtle 1 px border and crisp `⌃⌄` SVG.
pub fn caret<'a, M: 'a>(look: &Look, alpha: f32) -> Element<'a, M> {
    let (badge, edge) = if look.dark {
        (Color::from_rgba(1.0, 1.0, 1.0, 0.09), Color::from_rgba(1.0, 1.0, 1.0, 0.11))
    } else {
        (Color::from_rgba(0.059, 0.090, 0.165, 0.06), Color::from_rgba(0.059, 0.090, 0.165, 0.09))
    };
    let badge = Color { a: badge.a * alpha, ..badge };
    let edge = Color { a: edge.a * alpha, ..edge };
    let ink = Color { a: alpha, ..look.fg };
    let glyph = widget::svg(widget::svg::Handle::from_memory(CHEVRON_SVG))
        .width(11)
        .height(12)
        .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |_| cosmic::iced::widget::svg::Style {
            color: Some(ink),
        })));
    plain(
        widget::container(glyph).center(22),
        badge,
        Border { radius: 11.0.into(), width: 1.0, color: edge },
    )
    .width(22)
    .height(22)
    .into()
}

struct State {
    id: u64,
}

impl Default for State {
    fn default() -> Self {
        Self { id: NEXT_SELECT_ID.fetch_add(1, Ordering::Relaxed) }
    }
}

struct LumeSelect<'a, M> {
    trigger: Element<'a, M>,
    /// The same field while its list is open, when it is drawn whole for it
    /// (which list is open is not known when the page is built).
    open: Option<Element<'a, M>>,
    labels: Vec<String>,
    selected: Option<usize>,
    on_select: Box<dyn Fn(usize) -> M>,
    look: Look,
    /// what whoever reads the window knows it by.
    #[cfg(feature = "a11y")]
    id: widget::Id,
}

impl<M> LumeSelect<'_, M> {
    fn open(&self, select_id: u64, layout: Layout<'_>) {
        // Convert virtual (unscrolled FastWheel) layout bounds into
        // true window-relative coordinates for Wayland xdg_positioner.
        let b = layout.bounds();
        let v = layout.virtual_offset();
        let trigger = Rectangle { x: b.x - v.x, y: b.y - v.y, width: b.width, height: b.height };
        send_open(OpenRequest { select_id, trigger, labels: self.labels.clone(), selected: self.selected });
    }
}

impl<'a, M: Clone + 'static> Widget<M, cosmic::Theme, cosmic::Renderer> for LumeSelect<'a, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Fixed(30.0))
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        std::iter::once(&self.trigger).chain(&self.open).map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        let mut fields: Vec<_> = std::iter::once(&mut self.trigger).chain(&mut self.open).collect();
        tree.diff_children(&mut fields);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        if let Some(open) = &mut self.open {
            // Of the size of the closed one, whose place it takes.
            open.as_widget_mut().layout(&mut tree.children[1], renderer, limits);
        }
        self.trigger.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let is_open = ACTIVE_SELECT_ID.load(Ordering::Relaxed) == state.id;
        let bounds = layout.bounds();
        if let Some(open) = &self.open {
            let (field, tree) = if is_open { (open, &tree.children[1]) } else { (&self.trigger, &tree.children[0]) };
            field.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            return;
        }
        if cursor.is_over(bounds) || is_open {
            let hover_bg = if self.look.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.06)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.045)
            };
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border { radius: 9.0.into(), ..Default::default() },
                    ..Default::default()
                },
                Background::Color(hover_bg),
            );
        }
        self.trigger.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        if is_open {
            // Paint the open accent circle over the 22×22 circular well (matching `.lume-select.open .lume-chev-well`).
            let well = Rectangle {
                x: bounds.x + bounds.width - 4.0 - 22.0,
                y: bounds.y + (bounds.height - 22.0) * 0.5,
                width: 22.0,
                height: 22.0,
            };
            renderer.fill_quad(
                renderer::Quad {
                    bounds: well,
                    border: Border { radius: 11.0.into(), ..Default::default() },
                    ..Default::default()
                },
                Background::Color(self.look.accent),
            );
            // Re-draw white chevron glyph centered in the accent circle.
            let icon_bounds = Rectangle {
                x: well.x + (22.0 - 11.0) * 0.5,
                y: well.y + (22.0 - 12.0) * 0.5,
                width: 11.0,
                height: 12.0,
            };
            use cosmic::iced::advanced::svg::Renderer as _;
            renderer.draw_svg(
                cosmic::iced::advanced::svg::Svg {
                    handle: widget::svg::Handle::from_memory(CHEVRON_SVG),
                    color: Some(Color::WHITE),
                    rotation: cosmic::iced::Radians(0.0),
                    opacity: 1.0,
                    border_radius: [0.0; 4],
                    snap: true,
                },
                icon_bounds,
                well,
            );
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        // Deliver any selection picked in the Wayland `xdg_popup` immediately.
        if let Some(chosen) = take_result(state.id) {
            shell.publish((self.on_select)(chosen));
            shell.request_redraw();
        }
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            if cursor.is_over(layout.bounds()) && !self.labels.is_empty() {
                self.open(state.id, layout);
                shell.capture_event();
                shell.request_redraw();
            }
        }
        #[cfg(feature = "a11y")]
        if let Event::A11y(id, asked) = event
            && cosmic::iced_accessibility::IdEq::eq(&self.id, id)
        {
            if matches!(asked.action, cosmic::iced_accessibility::accesskit::Action::Click) && !self.labels.is_empty() {
                self.open(state.id, layout);
                shell.request_redraw();
            }
            shell.capture_event();
        }
    }

    #[cfg(feature = "a11y")]
    fn id(&self) -> Option<widget::Id> {
        Some(self.id.clone())
    }

    #[cfg(feature = "a11y")]
    fn set_id(&mut self, id: widget::Id) {
        self.id = id;
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        use cosmic::iced_accessibility::accesskit::{Action, HasPopup, Node, Rect, Role};
        let b = layout.bounds();
        let mut node = Node::new(Role::ComboBox);
        node.set_bounds(Rect::new(f64::from(b.x), f64::from(b.y), f64::from(b.x + b.width), f64::from(b.y + b.height)));
        node.set_has_popup(HasPopup::Listbox);
        node.set_expanded(ACTIVE_SELECT_ID.load(Ordering::Relaxed) == tree.state.downcast_ref::<State>().id);
        if let Some(says) = self.selected.and_then(|i| self.labels.get(i)) {
            node.set_value(says.as_str());
        }
        if self.labels.is_empty() {
            node.set_disabled();
        } else {
            node.add_action(Action::Click);
        }
        cosmic::iced_accessibility::A11yTree::leaf(node, self.id.clone())
    }

    /// A click there is its own.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, _: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let b = layout.bounds();
        out.push(cosmic::iced_accessibility::Over::new(b.x, b.y, b.width, b.height, cosmic::iced_accessibility::Cover::Taken));
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_popup() -> PopupState {
        PopupState::new(
            window::Id::unique(),
            OpenRequest {
                select_id: 1,
                trigger: Rectangle::default(),
                labels: vec![
                    "Adwaita Sans".into(),
                    "Geist Mono".into(),
                    "Inter".into(),
                    "Noto Sans".into(),
                    "Noto Serif".into(),
                    "SF Mono".into(),
                    "SF Pro Text".into(),
                ],
                selected: Some(0),
            },
        )
    }

    #[test]
    fn a_menu_is_as_tall_as_its_rows_until_it_scrolls() {
        let menu = Menu::now();
        assert_eq!(menu.height(0), menu.row_h + 2.0 * menu.pad);
        assert_eq!(menu.height(3), 3.0 * menu.row_h + 2.0 * menu.gap + 2.0 * menu.pad);
        assert_eq!(menu.height(40), MAX_MENU_H);
        // The last row, chosen, is in view.
        let last = menu.rows_h(40);
        assert_eq!(scroll_offset_for(39, 40), last - (MAX_MENU_H - 2.0 * menu.pad));
        assert_eq!(scroll_offset_for(2, 3), 0.0);
    }

    /// The compositor turns the anchor over and not the offset.
    #[test]
    fn a_menu_is_under_its_field_and_only_slides() {
        let trigger = Rectangle { x: 700.0, y: 400.0, width: 120.0, height: 30.0 };
        let req = OpenRequest { select_id: 1, trigger, labels: vec!["a".into(), "b".into()], selected: None };
        let at = popup_settings(window::Id::unique(), window::Id::unique(), &req).positioner;
        // The anchor is the field, which is never past the window.
        assert_eq!(at.anchor_rect, Rectangle { x: 700, y: 400, width: 120, height: 30 });
        if !nevoa() {
            assert_eq!((at.offset, at.constraint_adjustment), ((0, 6), 15), "today's");
            return;
        }
        let room = Menu::room();
        assert_eq!(430.0 + at.offset.1 as f32 + room.top, 430.0 + FIELD_GAP);
        // Its right side is the field's.
        assert_eq!(820.0 + at.offset.0 as f32 - room.side, 820.0);
        // Turned over, the room of one side would be the other's.
        assert_eq!(at.constraint_adjustment, 3);
    }

    #[test]
    fn the_second_click_of_a_double_one_picks_nothing() {
        let pop = sample_popup();
        assert_eq!(pop.takes_clicks(pop.opened + Duration::from_millis(200)), !nevoa());
        assert!(pop.takes_clicks(pop.opened + Duration::from_millis(500)));
    }

    #[test]
    fn typeahead_jumps_prefixes_and_cycles_single_letter() {
        let mut pop = sample_popup();
        let t0 = Instant::now();
        // Single letter jumps to first match ("Noto Sans").
        assert_eq!(pop.type_char("n", t0), Some(3));
        // Repeating same single letter cycles to next match ("Noto Serif").
        assert_eq!(pop.type_char("n", t0 + Duration::from_millis(120)), Some(4));
        // Multi-character prefix ("sf p") jumps straight to "SF Pro Text".
        let t1 = t0 + Duration::from_millis(1000);
        assert_eq!(pop.type_char("s", t1), Some(5));
        assert_eq!(pop.type_char("f", t1 + Duration::from_millis(80)), Some(5));
        assert_eq!(pop.type_char(" ", t1 + Duration::from_millis(160)), Some(5));
        assert_eq!(pop.type_char("p", t1 + Duration::from_millis(240)), Some(6));
    }
}
