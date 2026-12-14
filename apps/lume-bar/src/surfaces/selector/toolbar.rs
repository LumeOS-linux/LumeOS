// SPDX-License-Identifier: GPL-3.0-or-later
//! Action toolbar (`ShotToolbar.qml`, `KeyCap.qml`, `SizeReadout.qml`, and the
//! `id: toolbar` host block + geometry helpers in `SelectorWindow.qml`).

use std::collections::HashMap;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit, Wrapping};
use cosmic::iced::widget::row;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Length, Padding, Point, Rectangle, Shadow, Size, Vector, mouse,
};
use cosmic::widget::{self, container, mouse_area, svg, text};
use lume_shell_core::shot::{Action, Rect};
use lume_ui::{palette, tokens};

use super::{Msg, kit};
use crate::Look;
use crate::topbar::AppIcon;

/// Toolbar card height (`ShotToolbar.qml`: 28 px segments + 4 above and below).
pub(super) const TOOLBAR_H: f32 = 36.0;
/// Toolbar segment height (`ShotToolbar.qml:80`).
pub(super) const SEG_H: f32 = 28.0;
/// Widest the left info slot grows (`ShotToolbar.qml:37` `slotReach`).
pub(super) const SLOT_REACH: f32 = 360.0;
/// Margin from the screen's top or bottom edge (`SelectorWindow.qml:723,725`).
pub(super) const EDGE_MARGIN: f32 = 24.0;
/// Frozen topbar height (`Theme.size.barHeight`, `main.rs` `BAR_H`, `toasts.rs`).
pub(super) const BAR_H: f32 = 38.0;
/// Gap below the frozen bar on the bar's output (`SelectorWindow.qml:725`).
pub(super) const UNDER_BAR_GAP: f32 = 16.0;
/// Minimum horizontal inset of the toolbar card from screen edges (`SelectorWindow.qml:728`).
const MIN_X: f32 = 8.0;
/// KeyCap dimensions and corner radius (`KeyCap.qml:12-16`).
const KEYCAP_H: f32 = 18.0;
const KEYCAP_RADIUS: f32 = 4.0;
/// Fixed right-aligned width for `"0000 × 0000"` (`SizeReadout.qml:13-22`).
const SIZE_READOUT_W: f32 = 82.0;
/// Framework7 icon optical scale (`main.rs` `F7_SCALE`, `Theme.macIconScale`).
const F7_SCALE: f32 = 0.9;

/// Clickable button in the action toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarBtn {
    TakeSel,
    Copy,
    Annotate,
    Ocr,
    Screen,
    Close,
}

/// Axis-aligned rectangle zone `{ x0, y0, x1, y1 }` (`chipSlots.js`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Zone {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Zone {
    pub(super) fn expand(self, pad: f32) -> Self {
        Self { x0: self.x0 - pad, y0: self.y0 - pad, x1: self.x1 + pad, y1: self.y1 + pad }
    }
}

/// Open-interval box overlap (`chipSlots.js:10-12` `meets`).
pub(super) fn meets(l: f32, t: f32, r: f32, b: f32, z: Zone) -> bool {
    l < z.x1 && r > z.x0 && t < z.y1 && b > z.y0
}

/// Hover target shown in the toolbar's left slot when `target_slot` returns `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DockedTarget {
    pub title: String,
    pub app_id: String,
    pub is_window: bool,
    pub size_label: String,
}

/// Content shown in the toolbar's left slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DockedSlot {
    Size { size_text: String, scale_text: String, can_take: bool },
    Target { target: DockedTarget, dimmed: bool },
}

/// Bottom slot `y` of the toolbar (`SelectorWindow.qml:723`).
pub(super) fn bottom_y(sh: f32) -> f32 {
    sh - EDGE_MARGIN - TOOLBAR_H
}

/// Top slot `y` of the toolbar: 24 px from the top edge, or 16 px under the
/// frozen 38 px bar on the bar's output (`SelectorWindow.qml:725`).
pub(super) fn top_y(on_bar_screen: bool) -> f32 {
    if on_bar_screen { BAR_H + UNDER_BAR_GAP } else { EDGE_MARGIN }
}

/// Estimated width of the fixed actions side of the toolbar (`ShotToolbar.qml:36`
/// `actionsWidth = row.implicitWidth + 8`), used for `toolbarZone` and `blocks`.
pub(super) fn estimate_actions_width(ocr_available: bool) -> f32 {
    // Seg: 14 pad + 18 icon + 8 gap + label + 8 gap + 18 keycap = 66 + label_w.
    let seg_w = |label: &str| 66.0 + label.chars().count() as f32 * 7.4;
    let copy = seg_w("Copy");
    let annotate = seg_w("Annotate");
    let text_seg = if ocr_available { seg_w("Text") + 2.0 } else { 0.0 };
    let sep = 13.0;
    let screen = seg_w("Screen");
    let close = SEG_H;
    // 4 spacings of 2 px between 5 always-visible items (+ 2 px already in text_seg), + 8 px card pad.
    copy + annotate + text_seg + sep + screen + close + 8.0 + 8.0
}

/// Estimated width of the left slot when open (`ShotToolbar.qml:42`), capped at `SLOT_REACH`.
pub(super) fn estimate_slot_width(slot: &DockedSlot) -> f32 {
    let info_w = match slot {
        DockedSlot::Size { scale_text, can_take, .. } => {
            let scale_w = if scale_text.is_empty() { 0.0 } else { 8.0 + scale_text.chars().count() as f32 * 7.0 };
            let btn_w = if *can_take { 8.0 + SEG_H } else { 0.0 };
            // SizeReadout + optional take button + 8 gap + 13 divider.
            SIZE_READOUT_W + scale_w + btn_w + 8.0 + 13.0
        }
        DockedSlot::Target { target, .. } => {
            let title_w = (target.title.chars().count() as f32 * 7.4).min(200.0);
            let size_w = target.size_label.chars().count() as f32 * 7.0;
            // 16 icon + 8 + title + 8 + size + 8 + 13 divider.
            16.0 + 8.0 + title_w + 8.0 + size_w + 8.0 + 13.0
        }
    };
    (info_w + 8.0).ceil().min(SLOT_REACH)
}

/// Toolbar horizontal origin (`SelectorWindow.qml:728`).
pub(super) fn toolbar_x(sw: f32, actions_w: f32, slot_w: f32) -> f32 {
    ((sw - actions_w) / 2.0 - slot_w).max(MIN_X).round()
}

/// The toolbar's reservation zone at slot `y`, at the widest it gets (`slotReach` 360)
/// so chip slot placement does not depend on where chips went (`SelectorWindow.qml:797-800`).
pub(super) fn toolbar_zone(sw: f32, y: f32, actions_w: f32) -> Zone {
    let l = (sw - actions_w) / 2.0;
    Zone { x0: l - SLOT_REACH, y0: y, x1: l + actions_w, y1: y + TOOLBAR_H }
}

/// Whether the toolbar at slot `y` would cover (within 8 px) the selection with
/// its outline and 12 px handle hit boxes, or the floating size chip (`SelectorWindow.qml:803-809`).
pub(super) fn toolbar_blocks(tb_x: f32, tb_w: f32, y: f32, hole: Rect, floating_size_chip: Option<Rect>) -> bool {
    let z = Zone { x0: tb_x - 8.0, y0: y - 8.0, x1: tb_x + tb_w + 8.0, y1: y + TOOLBAR_H + 8.0 };
    if meets(hole.x - 12.0, hole.y - 12.0, hole.x + hole.w + 12.0, hole.y + hole.h + 12.0, z) {
        return true;
    }
    if let Some(chip) = floating_size_chip
        && meets(chip.x, chip.y, chip.x + chip.w, chip.y + chip.h, z)
    {
        return true;
    }
    false
}

/// `Theme.overlay(a)` (`common/Theme.qml:39-41`), derived from `Look`.
pub(super) fn overlay(look: &Look, a: f32) -> Color {
    let ink = if look.dark { look.fg_on_accent } else { Color::BLACK };
    Color { a: if look.dark { a } else { a * 0.75 }, ..ink }
}

/// ShotSurface.qml's fill in the dark: GNOME's --popover-bg-color, not the
/// theme's plate (#26262b), so the toolbar, the chips and the selected
/// segment over them read as the QML's. White in the light.
const SHOT_SURFACE_DARK: Color = Color::from_rgb(0x2e as f32 / 255.0, 0x2e as f32 / 255.0, 0x33 as f32 / 255.0);

/// Opaque popover plate colors (`ShotSurface.qml`, shared with `chip_style`).
pub(super) fn plate_colors(look: &Look) -> (Color, Color, Color) {
    let fill = if look.dark { SHOT_SURFACE_DARK } else { Color::WHITE };
    let ink = if look.dark { look.fg_on_accent } else { Color::BLACK };
    let edge = palette::over(fill, ink, 0.16);
    let shadow = Color { a: look.card.shadow.a * 0.4, ..look.card.shadow };
    (fill, edge, shadow)
}

/// Key hint keycap (`KeyCap.qml`).
fn keycap(key: &str, on_accent: bool, look: &Look) -> Element<'static, Msg> {
    let border_color = if on_accent {
        Color { a: 0.32, ..look.fg_on_accent }
    } else {
        overlay(look, 0.32)
    };
    let text_color = if on_accent {
        Color { a: 0.72, ..look.fg_on_accent }
    } else {
        look.fg_subtle
    };
    let width = if key.chars().count() <= 1 { Length::Fixed(KEYCAP_H) } else { Length::Shrink };
    container(
        text(key.to_string())
            .size(lume_ui::text::px(10.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(text_color)),
    )
    .height(KEYCAP_H)
    .width(width)
    .padding([0, if key.chars().count() <= 1 { 0 } else { 4 }])
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: None,
        border: Border { radius: KEYCAP_RADIUS.into(), width: 0.5, color: border_color },
        ..Default::default()
    })))
    .into()
}

/// 13 × 28 slot holding a centred 1 × 16 vertical divider (`ShotToolbar.qml:207-216,248-257`).
fn divider(look: &Look) -> Element<'static, Msg> {
    let color = overlay(look, 0.14);
    container(
        container(widget::Space::new().width(1).height(16)).class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style { background: Some(Background::Color(color)), ..Default::default() }
        }))),
    )
    .width(13)
    .height(SEG_H)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .into()
}

/// Tabular-width capture size readout (`SizeReadout.qml`).
fn size_readout(size_text: &str, scale_text: &str, look: &Look) -> Element<'static, Msg> {
    let mut items: Vec<Element<'static, Msg>> = vec![
        container(
            text(size_text.to_string())
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .width(SIZE_READOUT_W)
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .into(),
    ];
    if !scale_text.is_empty() {
        items.push(
            text(scale_text.to_string())
                .size(lume_ui::text::px(12.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
        );
    }
    row(items).spacing(8).align_y(Alignment::Center).into()
}

struct SegSpec<'a> {
    btn: ToolbarBtn,
    icon: &'static str,
    f7_icon: bool,
    label: &'a str,
    hint: &'a str,
    on: bool,
    primary: bool,
    hovered: bool,
    pressed: bool,
}

/// One segment button in the toolbar (`ShotToolbar.qml:72-112` `Seg` + `HoverButton.qml`).
fn seg(output: &str, spec: SegSpec<'_>, look: &Look) -> Element<'static, Msg> {
    let inked = spec.on && spec.primary;
    let bg = if spec.on {
        if spec.primary {
            if spec.pressed {
                Some(palette::over(look.accent, Color::BLACK, 0.16))
            } else if spec.hovered {
                Some(palette::over(look.accent, Color::WHITE, 0.08))
            } else {
                Some(look.accent)
            }
        } else {
            // Selected mode: quiet grey fill, not the accent (`ShotToolbar.qml:17-18,84-85`).
            Some(overlay(look, 0.17))
        }
    } else if spec.pressed {
        Some(overlay(look, 0.17))
    } else if spec.hovered {
        Some(overlay(look, 0.09))
    } else {
        None
    };

    let fg = if inked { look.fg_on_accent } else { look.fg };
    let icon_sz = if spec.f7_icon { (18.0 * F7_SCALE).round() } else { 18.0 };
    // `fill: b.on ? 1 : 0` (ShotToolbar.qml `Seg`): the selected mode's glyph is the filled one.
    let icon_name = match (spec.on, spec.icon) {
        (true, "content_copy") => "content_copy_filled",
        (true, "pencil") => "pencil_filled",
        (true, "document_scanner") => "document_scanner_filled",
        (true, "screenshot_monitor") => "screenshot_monitor_filled",
        (_, name) => name,
    };
    let icon_el: Element<'static, Msg> = container(kit::icon(icon_name, icon_sz, fg))
        .width(18)
        .height(18)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into();

    let content: Element<'static, Msg> = if spec.label.is_empty() {
        container(icon_el)
            .width(SEG_H)
            .height(SEG_H)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    } else {
        let mut items: Vec<Element<'static, Msg>> = vec![icon_el];
        let mut lbl = text(spec.label.to_string())
            .size(lume_ui::text::px(13.0))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg));
        if spec.on {
            lbl = lbl.font(cosmic::font::semibold());
        }
        items.push(lbl.into());
        if !spec.hint.is_empty() {
            items.push(keycap(spec.hint, inked, look));
        }
        let hpad = if spec.hint.is_empty() { 10.0 } else { 7.0 };
        container(row(items).spacing(8).align_y(Alignment::Center))
            .height(SEG_H)
            .padding(Padding { top: 0.0, right: hpad, bottom: 0.0, left: hpad })
            .align_y(Alignment::Center)
            .into()
    };

    let styled = container(content).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: bg.map(Background::Color),
        border: Border { radius: tokens::RADIUS_CTL.into(), ..Default::default() },
        ..Default::default()
    })));

    // Fire on release when armed so the layer's input zone never clears mid-press.
    let out = output.to_string();
    mouse_area(styled)
        .interaction(mouse::Interaction::Pointer)
        .on_enter(Msg::ToolbarBtnHover(Some((out.clone(), spec.btn))))
        .on_exit(Msg::ToolbarBtnExit(out.clone(), spec.btn))
        .on_press(Msg::ToolbarBtnPress(out.clone(), spec.btn))
        .on_release(Msg::ToolbarBtnRelease(out, spec.btn))
        .into()
}

/// Parameters for building an output's action toolbar view.
pub(super) struct ToolbarParams<'a> {
    pub output: &'a str,
    pub action: Action,
    pub ocr_available: bool,
    pub slot: Option<&'a DockedSlot>,
    pub icons: &'a HashMap<String, Option<AppIcon>>,
    pub y: f32,
    pub enter_offset: f32,
    pub opacity: f32,
    pub slot_t: f32,
    pub interactive: bool,
    pub hovered_btn: Option<ToolbarBtn>,
    pub armed_btn: Option<ToolbarBtn>,
    pub look: &'a Look,
}

/// Builds the full-screen positioned toolbar layer (`ShotToolbar.qml` + `SelectorWindow.qml:715-741`).
pub(super) fn view(p: ToolbarParams<'_>) -> Element<'static, Msg> {
    let look = p.look;
    let is_hov = |b| p.hovered_btn == Some(b);
    let is_prs = |b| p.armed_btn == Some(b);

    // Right side: Copy [C] | Annotate [A] | Text [T] | divider | Screen [F] | x
    let mut act_items: Vec<Element<'static, Msg>> = vec![
        seg(
            p.output,
            SegSpec {
                btn: ToolbarBtn::Copy,
                icon: "content_copy",
                f7_icon: false,
                label: "Copy",
                hint: "C",
                on: p.action == Action::Copy,
                primary: false,
                hovered: is_hov(ToolbarBtn::Copy),
                pressed: is_prs(ToolbarBtn::Copy),
            },
            look,
        ),
        seg(
            p.output,
            SegSpec {
                btn: ToolbarBtn::Annotate,
                icon: "pencil",
                f7_icon: false,
                label: "Annotate",
                hint: "A",
                on: p.action == Action::Annotate,
                primary: false,
                hovered: is_hov(ToolbarBtn::Annotate),
                pressed: is_prs(ToolbarBtn::Annotate),
            },
            look,
        ),
    ];
    if p.ocr_available {
        act_items.push(seg(
            p.output,
            SegSpec {
                btn: ToolbarBtn::Ocr,
                icon: "document_scanner",
                f7_icon: false,
                label: "Text",
                hint: "T",
                on: p.action == Action::Ocr,
                primary: false,
                hovered: is_hov(ToolbarBtn::Ocr),
                pressed: is_prs(ToolbarBtn::Ocr),
            },
            look,
        ));
    }
    act_items.push(divider(look));
    act_items.push(seg(
        p.output,
        SegSpec {
            btn: ToolbarBtn::Screen,
            icon: "screenshot_monitor",
            f7_icon: false,
            label: "Screen",
            hint: "F",
            on: false,
            primary: false,
            hovered: is_hov(ToolbarBtn::Screen),
            pressed: is_prs(ToolbarBtn::Screen),
        },
        look,
    ));
    act_items.push(seg(
        p.output,
        SegSpec {
            btn: ToolbarBtn::Close,
            icon: "close",
            f7_icon: false,
            label: "",
            hint: "",
            on: false,
            primary: false,
            hovered: is_hov(ToolbarBtn::Close),
            pressed: is_prs(ToolbarBtn::Close),
        },
        look,
    ));
    let actions: Element<'static, Msg> = row(act_items).spacing(2).align_y(Alignment::Center).into();

    // Left slot: docked size + take button, or docked hover target (dimmed while card hovered).
    let (has_slot, slot_opacity, slot_inner): (bool, f32, Element<'static, Msg>) = match p.slot {
        Some(DockedSlot::Size { size_text, scale_text, can_take }) => {
            let mut items: Vec<Element<'static, Msg>> = vec![size_readout(size_text, scale_text, look)];
            if *can_take {
                items.push(seg(
                    p.output,
                    SegSpec {
                        btn: ToolbarBtn::TakeSel,
                        icon: "check",
                        f7_icon: false,
                        label: "",
                        hint: "",
                        on: true,
                        primary: true,
                        hovered: is_hov(ToolbarBtn::TakeSel),
                        pressed: is_prs(ToolbarBtn::TakeSel),
                    },
                    look,
                ));
            }
            items.push(divider(look));
            (true, 1.0, row(items).spacing(8).align_y(Alignment::Center).into())
        }
        Some(DockedSlot::Target { target, dimmed }) => {
            let icon_el: Element<'static, Msg> = match p.icons.get(&target.app_id).and_then(Option::as_ref) {
                Some(AppIcon::Svg(h)) => svg(h.clone()).width(16).height(16).into(),
                Some(AppIcon::Raster(h)) => widget::image(h.clone()).width(16).height(16).into(),
                None => kit::icon(if target.is_window { "select_window" } else { "monitor" }, 16.0, look.fg),
            };
            let title_el = container(
                text(target.title.clone())
                    .size(lume_ui::text::px(13.0))
                    .wrapping(Wrapping::None)
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                    .class(cosmic::style::Text::Color(look.fg)),
            )
            .max_width(200.0);
            let size_el = text(target.size_label.clone())
                .size(lume_ui::text::px(12.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle));
            let target_row: Element<'static, Msg> = row![icon_el, title_el, size_el].spacing(8).align_y(Alignment::Center).into();
            let opacity = if *dimmed { 0.55 } else { 1.0 };
            (true, opacity, row![target_row, divider(look)].spacing(8).align_y(Alignment::Center).into())
        }
        None => (false, 1.0, widget::Space::new().width(0).height(0).into()),
    };

    // Always keep Motion in the slot tree so dimming 1.0 <-> 0.55 never resets child state.
    let slot_el: Element<'static, Msg> = widget::motion(slot_inner).opacity(slot_opacity).into();

    let (fill, edge, shadow) = plate_colors(look);
    let pin = ToolbarPin {
        output: p.output.to_string(),
        children: [slot_el, actions],
        has_slot,
        y: p.y,
        enter_offset: p.enter_offset,
        slot_t: p.slot_t.clamp(0.0, 1.0),
        interactive: p.interactive,
        fill,
        edge,
        shadow,
    };

    widget::motion(Element::new(pin)).opacity(p.opacity.clamp(0.0, 1.0)).into()
}

/// Full-screen layout & input-catcher for the toolbar card.
///
/// Lays out the actions row and left slot from true text metrics so the actions
/// stay on their exact pixel while the card grows to the left, clips the left
/// slot to its animated width, draws the opaque popover plate, and absorbs all
/// clicks/wheels/hovers on the card so they never reach `SelectorSurface`.
struct ToolbarPin<'a> {
    output: String,
    children: [Element<'a, Msg>; 2], // [0] = left slot, [1] = actions row
    has_slot: bool,
    y: f32,
    enter_offset: f32,
    slot_t: f32,
    interactive: bool,
    fill: Color,
    edge: Color,
    shadow: Color,
}

#[derive(Default)]
struct ToolbarPinState {
    card_rect: Rectangle,
    slot_clip: Rectangle,
    hovered: bool,
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for ToolbarPin<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ToolbarPinState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ToolbarPinState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let full = limits.max();
        let act_limits = layout::Limits::new(Size::ZERO, Size::new((full.width - 16.0).max(0.0), TOOLBAR_H));
        let act_node = self.children[1].as_widget_mut().layout(&mut tree.children[1], renderer, &act_limits);
        let act_size = act_node.size();
        let actions_w = act_size.width + 8.0;

        let slot_limits = layout::Limits::new(Size::ZERO, Size::new(SLOT_REACH, TOOLBAR_H));
        let slot_node = self.children[0].as_widget_mut().layout(&mut tree.children[0], renderer, &slot_limits);
        let slot_size = slot_node.size();

        let full_slot_w = if self.has_slot && slot_size.width > 0.0 {
            (slot_size.width + 8.0).ceil().min(SLOT_REACH)
        } else {
            0.0
        };
        let actions_left = ((full.width - actions_w) / 2.0).max(MIN_X);
        let max_slot = (actions_left - MIN_X).max(0.0).min(SLOT_REACH);
        let shown_slot_w = (full_slot_w.min(max_slot) * self.slot_t).round();

        let card_x = (actions_left - shown_slot_w).max(MIN_X).round();
        let card_w = (actions_w + shown_slot_w).min((full.width - 2.0 * MIN_X).max(0.0));
        let card_y = (self.y + self.enter_offset).round();

        let slot_node = slot_node.move_to(Point::new(card_x + 8.0, card_y + (TOOLBAR_H - slot_size.height) / 2.0));
        let act_node = act_node.move_to(Point::new(
            card_x + card_w - 4.0 - act_size.width,
            card_y + (TOOLBAR_H - act_size.height) / 2.0,
        ));

        let state = tree.state.downcast_mut::<ToolbarPinState>();
        state.card_rect = Rectangle::new(Point::new(card_x, card_y), Size::new(card_w, TOOLBAR_H));
        state.slot_clip = Rectangle::new(Point::new(card_x + 4.0, card_y), Size::new(shown_slot_w, TOOLBAR_H));

        layout::Node::with_children(full, vec![slot_node, act_node])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        for ((child, child_tree), child_layout) in
            self.children.iter_mut().zip(tree.children.iter_mut()).zip(layout.children())
        {
            child.as_widget_mut().operate(child_tree, child_layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        viewport: &Rectangle,
    ) {
        let origin = layout.bounds().position();
        let state = tree.state.downcast_mut::<ToolbarPinState>();
        if !self.interactive {
            if state.hovered {
                state.hovered = false;
                shell.publish(Msg::ToolbarHover { output: self.output.clone(), hovered: false, pos: None });
            }
            return;
        }

        let card_rect = Rectangle {
            x: origin.x + state.card_rect.x,
            y: origin.y + state.card_rect.y,
            width: state.card_rect.width,
            height: state.card_rect.height,
        };
        let slot_clip = Rectangle {
            x: origin.x + state.slot_clip.x,
            y: origin.y + state.slot_clip.y,
            width: state.slot_clip.width,
            height: state.slot_clip.height,
        };

        let is_hovered = cursor.is_over(card_rect);
        let mut child_layouts = layout.children();
        let slot_layout = child_layouts.next().expect("slot layout");
        let act_layout = child_layouts.next().expect("actions layout");

        // Dispatch to action buttons first, then left-slot buttons (when unclipped).
        self.children[1].as_widget_mut().update(
            &mut tree.children[1],
            event,
            act_layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        let slot_cursor = if slot_clip.width > 0.5 && cursor.is_over(slot_clip) {
            cursor
        } else {
            mouse::Cursor::Unavailable
        };
        self.children[0].as_widget_mut().update(
            &mut tree.children[0],
            event,
            slot_layout,
            slot_cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );

        let state = tree.state.downcast_mut::<ToolbarPinState>();
        if matches!(event, Event::Mouse(_)) && is_hovered != state.hovered {
            state.hovered = is_hovered;
            let pos = cursor.position_in(layout.bounds());
            shell.publish(Msg::ToolbarHover { output: self.output.clone(), hovered: is_hovered, pos });
        }

        if is_hovered && let Event::Mouse(ev) = event {
            match ev {
                mouse::Event::CursorMoved { .. } | mouse::Event::CursorEntered => {
                    shell.publish(Msg::ToolbarPoke(self.output.clone()));
                    shell.capture_event();
                }
                mouse::Event::ButtonPressed(_)
                | mouse::Event::ButtonReleased(_)
                | mouse::Event::WheelScrolled { .. } => {
                    if !shell.is_event_captured() {
                        shell.capture_event();
                    }
                }
                _ => {}
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if !self.interactive {
            return mouse::Interaction::None;
        }
        let origin = layout.bounds().position();
        let state = tree.state.downcast_ref::<ToolbarPinState>();
        let card_rect = Rectangle {
            x: origin.x + state.card_rect.x,
            y: origin.y + state.card_rect.y,
            width: state.card_rect.width,
            height: state.card_rect.height,
        };
        if !cursor.is_over(card_rect) {
            return mouse::Interaction::None;
        }
        let mut child_layouts = layout.children();
        let slot_layout = child_layouts.next().expect("slot layout");
        let act_layout = child_layouts.next().expect("actions layout");

        let act = self.children[1].as_widget().mouse_interaction(&tree.children[1], act_layout, cursor, viewport, renderer);
        if act != mouse::Interaction::None {
            return act;
        }
        let slot_clip = Rectangle {
            x: origin.x + state.slot_clip.x,
            y: origin.y + state.slot_clip.y,
            width: state.slot_clip.width,
            height: state.slot_clip.height,
        };
        if slot_clip.width > 0.5 && cursor.is_over(slot_clip) {
            let s = self.children[0].as_widget().mouse_interaction(&tree.children[0], slot_layout, cursor, viewport, renderer);
            if s != mouse::Interaction::None {
                return s;
            }
        }
        mouse::Interaction::Idle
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
        let origin = layout.bounds().position();
        let state = tree.state.downcast_ref::<ToolbarPinState>();
        let card_rect = Rectangle {
            x: origin.x + state.card_rect.x,
            y: origin.y + state.card_rect.y,
            width: state.card_rect.width,
            height: state.card_rect.height,
        };
        let slot_clip = Rectangle {
            x: origin.x + state.slot_clip.x,
            y: origin.y + state.slot_clip.y,
            width: state.slot_clip.width,
            height: state.slot_clip.height,
        };

        // Opaque popover plate (`ShotSurface.qml`, radius 12).
        renderer.fill_quad(
            renderer::Quad {
                bounds: card_rect,
                border: Border { radius: tokens::RADIUS_GROUP.into(), width: 1.0, color: self.edge },
                shadow: Shadow { color: self.shadow, offset: Vector::new(0.0, 2.0), blur_radius: 10.0 },
                ..renderer::Quad::default()
            },
            Background::Color(self.fill),
        );

        let mut child_layouts = layout.children();
        let slot_layout = child_layouts.next().expect("slot layout");
        let act_layout = child_layouts.next().expect("actions layout");

        if slot_clip.width > 0.5 {
            renderer.with_layer(slot_clip, |renderer| {
                self.children[0].as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    slot_layout,
                    cursor,
                    &slot_clip,
                );
            });
        }

        self.children[1].as_widget().draw(
            &tree.children[1],
            renderer,
            theme,
            style,
            act_layout,
            cursor,
            viewport,
        );
    }
}
