//! lume design system on libcosmic.
//!
//! The tokens come from lumeos's services/Theme.qml (design system of
//! 2026-11-27); colors, radii and fonts reach libcosmic through the COSMIC
//! theme that lume-cosmic-theme writes, so widgets here only add what the
//! theme cannot say: layout, and a header bar of our own (the apps run with
//! libcosmic's header turned off).

#[cfg(all(test, feature = "a11y"))]
mod a11y_tests;
pub mod anim;
pub mod backing;
pub mod frame;
pub mod glass;
pub mod lights;
pub mod lume_icons;
pub mod pace;
pub mod palette;
pub mod relief;
pub mod scroll;
pub mod symbol;
pub mod shell;
pub mod sidebar;
pub mod tab_motion;
pub mod text;
pub mod theme;
pub mod told;
pub mod tone;
pub mod unified;
pub mod virtual_list;
pub mod window_state;

/// Whether what is built with it tells its windows, to whoever reads the
/// session's accessibility bus. What asks for a password or for his yes never
/// does: any program of his could press its buttons.
pub const TELLS_ITS_WINDOWS: bool = cfg!(feature = "a11y");

pub use unified::{Toolbar, unified_toolbar};

pub use tab_motion::TabMotion;

use cosmic::Element;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget;

pub mod tokens;
pub mod tuning;

fn on_background(theme: &cosmic::Theme) -> Color {
    theme.cosmic().on_bg_color().into()
}

/// A tab's content coming in after a switch ([`TabMotion::content`]: the
/// offset, px, and how far in, 0 to 1): moved by `motion`, and faded by a
/// veil of `background` laid over it (the content sits on that opaque
/// color, so this is its fade; the renderer's opacity does not reach the
/// text the terminal and the editor draw). Always the same two layers, so
/// the content keeps its state; the veil takes no input.
pub fn tab_entrance<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    motion: (f32, f32),
    background: impl Fn(&cosmic::Theme) -> Color + 'static,
) -> Element<'a, M> {
    tab_entrance_within(content, motion, 0.0, background)
}

/// The same for a content whose corners are round: the veil has them, `radius`,
/// and covers nothing past the curve.
pub fn tab_entrance_within<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    (dx, shown): (f32, f32),
    radius: impl Into<cosmic::iced::border::Radius>,
    background: impl Fn(&cosmic::Theme) -> Color + 'static,
) -> Element<'a, M> {
    let radius = radius.into();
    let veil = widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |theme| {
            let bg = background(theme);
            cosmic::iced::widget::container::Style {
                background: (shown < 0.999).then(|| Background::Color(Color { a: bg.a * (1.0 - shown), ..bg })),
                border: Border { radius, ..Default::default() },
                ..Default::default()
            }
        })));
    cosmic::iced::widget::Stack::with_children(vec![
        widget::motion(content).offset(cosmic::iced::Vector::new(dx, 0.0)).into(),
        veil.into(),
    ])
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// The glass's material, read once (settings.json, like the animations).
fn glass_material() -> glass::Material {
    static MATERIAL: std::sync::OnceLock<glass::Material> = std::sync::OnceLock::new();
    *MATERIAL.get_or_init(glass::Material::current)
}

/// A glass capsule's look for the tabs' header, in the app's own theme
/// (not the shell's: an app may pin light or dark), its shadow at
/// `TAB_GLASS_SHADOW`.
fn tab_glass_look(theme: &cosmic::Theme) -> glass::Look {
    let mut look = glass::Look::new(theme.cosmic().is_dark, glass_material());
    look.shadow.a *= tokens::TAB_GLASS_SHADOW;
    look
}

/// The active tab's chip: a glass capsule, the white rim on a plate a tone
/// under it (light), or COSMIC's card a step above the track (dark).
fn chip_look() -> glass::Look {
    let theme = cosmic::theme::active();
    let mut look = tab_glass_look(&theme);
    look.fill = if look.dark {
        let card: Color = theme.cosmic().primary_container_color().into();
        palette::over(card, on_background(&theme), tokens::TAB_CHIP_LIFT_DARK)
    } else {
        palette::over(look.fill, Color::BLACK, tokens::TAB_CHIP_TINT)
    };
    // The rim draws its edge: no outline under it.
    look.edge = None;
    look
}

/// Flat icon button for a header bar, GNOME style (no frame until hover).
pub fn header_icon<'a, M: Clone + 'static>(icon: &'static str, on_press: Option<M>) -> Element<'a, M> {
    widget::button::icon(widget::icon::from_name(icon).size(tokens::HEADER_ICON))
        .padding(tokens::header::ICON_PAD)
        .on_press_maybe(on_press)
        .into()
}

/// Empty space the width of a `header_icon`, to balance one on the other side.
pub fn header_slot<'a, M: 'a>() -> Element<'a, M> {
    widget::Space::new().width(f32::from(tokens::HEADER_ICON) + 2.0 * tokens::header::ICON_PAD).into()
}

/// The window title centered in a header bar: Title 3 emphasized, one line.
pub fn header_title<'a, M: 'a>(title: &'a str) -> Element<'a, M> {
    widget::container(crate::text::emphasized(title, crate::text::Style::Title3).wrapping(Wrapping::None))
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .clip(true)
        .into()
}

/// A header bar: `start` and `end` hug the edges, `center` takes the rest.
/// Pressing anywhere not taken by a control moves the window (`on_drag`).
pub fn header_bar<'a, M: Clone + 'static>(
    start: Element<'a, M>,
    center: Element<'a, M>,
    end: Element<'a, M>,
    on_drag: M,
) -> Element<'a, M> {
    // 5 at the sides as above and below a 30 px button in the 40 px bar.
    bar(vec![start, center, end], on_drag, tokens::HEADER_H, tokens::header::SIDE, None)
}

/// The window's frame in a header bar, for the windows the compositor leaves
/// to the app (`org.lumeos.*`): what [`header_bar_framed`] draws at its ends,
/// and the numbers an app with a strip of its own (the viewer) lays out by.
pub mod framed {
    use crate::{lights, tokens, unified};
    /// The strip's height: the unified toolbar's (Files' toolbar, the
    /// viewer). The lights sit in its middle, their centre 26 from the top.
    pub const STRIP_H: f32 = unified::STRIP_H;
    /// The lights' left edge, from the window's edge: as the compositor's
    /// own title bar (`BAR_OUTER_PADDING`) and Files (`LIGHTS_AT`) have it,
    /// the first light's centre 16 from the edge, so the lights line up
    /// with theirs when windows sit one over another.
    pub const LEFT: f32 = 9.0;
    /// The three lights, side by side.
    pub const LIGHTS_W: f32 = 2.0 * lights::PITCH + lights::SIZE;
    /// Where the first control starts, from the window's left edge: after
    /// the lights by the unified toolbar's room after them (92 - 77 = 15).
    pub const START_X: f32 = LEFT + LIGHTS_W + (unified::LIGHTS_W - unified::LIGHTS_END);
    /// The lights' room in a header bar's row, its spacing after it.
    pub const LIGHTS_SLOT: f32 = START_X - LEFT - tokens::header::SPACING;
    /// The right end, from the window's edge: a 30 control is as far from it
    /// as from the strip's top and bottom, plus the unified toolbar's extra.
    pub const END: f32 = (STRIP_H - tokens::header::BUTTON) / 2.0 + tokens::unified::END_EXTRA;
    /// How much taller than a plain [`crate::header_bar`].
    pub const EXTRA_H: f32 = STRIP_H - tokens::HEADER_H;
    /// The window menu's `⌄` ([`lights::window_menu_button`]) is this wide.
    pub const WINDOW_MENU_W: f32 = 20.0;
    /// Where `end` ends, from the window's right edge (for a popover under
    /// its last control): before the `⌄`.
    pub const END_X: f32 = END + WINDOW_MENU_W + tokens::header::SPACING;
    /// Room at the right end, before the `⌄`, so a title alone in the
    /// middle sits in the window's middle: the lights' side is this much
    /// wider than the `⌄`'s (with an empty `start`).
    pub const TITLE_BALANCE: f32 = LEFT + LIGHTS_SLOT - WINDOW_MENU_W - END;
}

/// [`header_bar`] with the window's frame in it: `lights` ([`lights::view`])
/// at the left end, then `start`, `center` and `end`, and the window menu's
/// `⌄` ([`lights::window_menu_button`]) at the right end. `framed::STRIP_H`
/// tall. Its empty parts move the window past the drag threshold
/// (`on_drag`) and a double-click zooms it (`on_double`), as the unified
/// toolbar's ([`unified::strip`]).
pub fn header_bar_framed<'a, M: Clone + 'static>(
    lights: Element<'a, M>,
    start: Element<'a, M>,
    center: Element<'a, M>,
    end: Element<'a, M>,
    window_menu: Element<'a, M>,
    on_drag: M,
    on_double: M,
) -> Element<'a, M> {
    let lights = widget::container(lights)
        .width(framed::LIGHTS_SLOT)
        .align_x(Alignment::Start)
        .align_y(Alignment::Center)
        .into();
    let bar = widget::container(
        widget::row::with_children(vec![lights, start, center, end, window_menu])
            .spacing(tokens::header::SPACING)
            .height(Length::Fill)
            .align_y(Alignment::Center),
    )
    .padding(cosmic::iced::Padding { top: 0.0, right: framed::END, bottom: 0.0, left: framed::LEFT })
    .width(Length::Fill)
    .height(framed::STRIP_H)
    .class(cosmic::style::Container::Custom(Box::new(move |theme| {
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(theme.cosmic().bg_color().into())),
            text_color: Some(on_background(theme)),
            icon_color: Some(on_background(theme)),
            ..Default::default()
        }
    })));
    unified::strip(bar, on_drag, on_double)
}

/// A lower header bar (`tokens::HEADER_COMPACT_H`) holding one `content`
/// edge to edge (the tabs' capsule and its round buttons), painted
/// `background` (the content's own color, so header and content read as
/// one surface).
pub fn header_bar_compact<'a, M: Clone + 'static>(content: Element<'a, M>, on_drag: M, background: Color) -> Element<'a, M> {
    let side = (tokens::HEADER_COMPACT_H - tokens::TAB_H) / 2.0;
    bar(vec![content], on_drag, tokens::HEADER_COMPACT_H, side, Some(background))
}

fn bar<'a, M: Clone + 'static>(
    children: Vec<Element<'a, M>>,
    on_drag: M,
    height: f32,
    side: f32,
    background: Option<Color>,
) -> Element<'a, M> {
    let bar = widget::container(
        widget::row::with_children(children)
            .spacing(tokens::header::SPACING)
            .height(Length::Fill)
            .align_y(Alignment::Center),
    )
    .padding([0.0, side])
    .width(Length::Fill)
    .height(height)
    .class(cosmic::style::Container::Custom(Box::new(move |theme| {
        let bg = background.unwrap_or_else(|| theme.cosmic().bg_color().into());
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(bg)),
            text_color: Some(on_background(theme)),
            icon_color: Some(on_background(theme)),
            ..Default::default()
        }
    })));
    widget::mouse_area(bar).begins_a_drag().on_press(on_drag).into()
}

/// Tabs as in macOS Tahoe's Finder: one capsule across the whole width,
/// the tabs sharing it equally (labels ellipsized). The current one sits
/// on a card-colored chip; the others are dimmed. A tab's close button
/// shows on hover only, in a slot each tab always keeps, so nothing moves.
/// A lone tab is the same chip without a close button (closing it would
/// close the window, and windows close from their title bar).
/// `edges` are the active pill's left and right edges, in tab units (tab
/// `i` spans `i..i + 1`): apart from `(i, i + 1)` while the pill slides and
/// stretches ([`TabMotion::edges`]); each tab's `glow` lights its name.
pub fn header_tabs<'a, M: Clone + 'static>(tabs: Vec<HeaderTab<'a, M>>, edges: (f32, f32)) -> Element<'a, M> {
    header_tabs_inner(tabs, edges, None, None, None::<fn(usize, Element<'a, M>) -> Element<'a, M>>)
}

/// Same as [`header_tabs`], letting the caller wrap each tab pill (e.g.
/// with a `DndDestination`, to drop files onto a tab).
pub fn header_tabs_wrapped<'a, M: Clone + 'static>(
    tabs: Vec<HeaderTab<'a, M>>,
    edges: (f32, f32),
    wrap_tab: impl Fn(usize, Element<'a, M>) -> Element<'a, M>,
) -> Element<'a, M> {
    header_tabs_inner(tabs, edges, None, None, Some(wrap_tab))
}

/// Same as [`header_tabs`], capping each tab at `max_tab_w` logical pixels so
/// fewer tabs stay centered at a comfortable width and shrink proportionally
/// once the track fills the header.
pub fn header_tabs_capped<'a, M: Clone + 'static>(
    tabs: Vec<HeaderTab<'a, M>>,
    edges: (f32, f32),
    max_tab_w: f32,
) -> Element<'a, M> {
    header_tabs_inner(tabs, edges, Some(max_tab_w), None, None::<fn(usize, Element<'a, M>) -> Element<'a, M>>)
}

/// Translucent frosted-glass pill tabs for unified translucent headers (e.g.
/// `lume-term`), using softer alpha for both the track and the active pill so
/// the frosted header shows through while keeping crisp legibility.
pub fn header_tabs_translucent<'a, M: Clone + 'static>(
    tabs: Vec<HeaderTab<'a, M>>,
    edges: (f32, f32),
    max_tab_w: f32,
    dark: bool,
) -> Element<'a, M> {
    header_tabs_inner(tabs, edges, Some(max_tab_w), Some(dark), None::<fn(usize, Element<'a, M>) -> Element<'a, M>>)
}

/// Same as [`header_tabs_translucent`], letting the caller wrap each tab pill
/// (e.g., with `DndSource` / `DndDestination` for cross-window tab dragging).
pub fn header_tabs_translucent_wrapped<'a, M: Clone + 'static>(
    tabs: Vec<HeaderTab<'a, M>>,
    edges: (f32, f32),
    max_tab_w: f32,
    dark: bool,
    wrap_tab: impl Fn(usize, Element<'a, M>) -> Element<'a, M>,
) -> Element<'a, M> {
    header_tabs_inner(tabs, edges, Some(max_tab_w), Some(dark), Some(wrap_tab))
}

fn translucent_capsule_look(dark: bool, is_chip: bool) -> glass::Look {
    let mut look = glass::Look::new(dark, glass_material());
    if dark {
        look.fill = if is_chip {
            Color::from_rgba(0.18, 0.20, 0.25, 0.98)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.08)
        };
        look.edge = Some(Color::from_rgba(1.0, 1.0, 1.0, if is_chip { 0.13 } else { 0.10 }));
        look.rim = Color::WHITE;
        look.rim_hi = if is_chip { 0.16 } else { 0.10 };
        look.rim_lo = 0.03;
        look.shadow = Color::from_rgba(0.0, 0.0, 0.0, if is_chip { 0.28 } else { 0.14 });
        look.fg = Color { a: 0.94, ..translucent_ink(dark) };
    } else {
        look.fill = if is_chip {
            Color::from_rgba(1.0, 1.0, 1.0, 0.98)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.72)
        };
        look.edge = Some(Color::from_rgba(15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0, if is_chip { 0.09 } else { 0.08 }));
        look.rim = Color::WHITE;
        look.rim_hi = 0.65;
        look.rim_lo = 0.15;
        look.shadow = Color::from_rgba(15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0, if is_chip { 0.11 } else { 0.04 });
        look.fg = Color::from_rgba(17.0 / 255.0, 19.0 / 255.0, 24.0 / 255.0, 0.92);
    }
    look
}

pub(crate) fn header_tabs_inner<'a, M: Clone + 'static, F>(
    tabs: Vec<HeaderTab<'a, M>>,
    edges: (f32, f32),
    max_tab_w: Option<f32>,
    translucent_dark: Option<bool>,
    wrap_tab: Option<F>,
) -> Element<'a, M>
where
    F: Fn(usize, Element<'a, M>) -> Element<'a, M>,
{
    let n = tabs.len().max(1);
    let closable = n > 1;
    let items: Vec<Element<'a, M>> = tabs
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let el = t.view(closable, translucent_dark);
            match &wrap_tab {
                Some(f) => f(i, el),
                None => el,
            }
        })
        .collect();
    let row = widget::row::with_children(items).width(Length::Fill).align_y(Alignment::Center);
    // The plate, from edge to edge (portions of 1000 per tab, at most 60
    // tabs' worth; tabs have no spacing, each pads itself by TAB_GAP / 2, as
    // the plate does).
    let units = n.min(60) as f32;
    let left = edges.0.clamp(0.0, units - 1.0);
    let right = edges.1.clamp(left + 0.05, units);
    let before = (left * 1000.0).round() as u16;
    let width = ((right - left) * 1000.0).round().max(1.0) as u16;
    let after = ((units - right) * 1000.0).round() as u16;
    let mut plate_row = Vec::with_capacity(3);
    if before > 0 {
        plate_row.push(widget::Space::new().width(Length::FillPortion(before)).into());
    }
    let chip = widget::Space::new().width(Length::Fill).height(CHIP_H);
    let chip_style = match translucent_dark {
        Some(dark) => translucent_capsule_look(dark, true),
        None => chip_look(),
    };
    plate_row.push(
        widget::container(glass::capsule(chip, chip_style).height(CHIP_H).padding(0.0))
        .padding([0.0, TAB_GAP / 2.0])
        .width(Length::FillPortion(width))
        .into(),
    );
    if after > 0 {
        plate_row.push(widget::Space::new().width(Length::FillPortion(after)).into());
    }
    let plate: Element<'a, M> = widget::row::with_children(plate_row).width(Length::Fill).into();
    let group = cosmic::iced::widget::Stack::with_children(vec![plate, row.into()]).width(Length::Fill);
    // The capsule all the tabs sit in, a tone off the header.
    let mut track = widget::container(group)
        .padding(tokens::TAB_INSET)
        .width(Length::Fill)
        .height(tokens::TAB_H)
        .class(cosmic::style::Container::Custom(Box::new(move |theme| {
            if let Some(dark) = translucent_dark {
                let (bg, edge) = if dark {
                    (Color::from_rgba(1.0, 1.0, 1.0, 0.06), Color::from_rgba(1.0, 1.0, 1.0, 0.08))
                } else {
                    (
                        Color::from_rgba(15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0, 0.065),
                        Color::from_rgba(15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0, 0.075),
                    )
                };
                return cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border { radius: (tokens::TAB_H / 2.0).into(), width: 1.0, color: edge },
                    ..Default::default()
                };
            }
            let mut tone = on_background(theme);
            tone.a = tokens::TAB_TRACK_TONES[tokens::TAB_TRACK];
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(tone)),
                border: Border { radius: (tokens::TAB_H / 2.0).into(), ..Default::default() },
                ..Default::default()
            }
        })));
    if let Some(cap) = max_tab_w {
        track = track.max_width((n as f32) * cap + 2.0 * tokens::TAB_INSET);
    }
    widget::container(track).center_x(Length::Fill).center_y(Length::Fill).into()
}

/// Room between two tabs (the chip's too).
const TAB_GAP: f32 = 2.0;
/// The active tab's chip, inside the track.
const CHIP_H: f32 = tokens::TAB_H - 2.0 * tokens::TAB_INSET;

/// A name's alpha when dim (an inactive tab's) and lit (glow 1): about
/// 70 % ink when lit, as Tahoe's (75 on 248), half when dim (116 on 230).
const NAME_DIM: f32 = tokens::dim::INACTIVE_TAB;
const NAME_LIT: f32 = 0.88;

pub struct HeaderTab<'a, M> {
    pub label: &'a str,
    pub active: bool,
    /// How lit the name is, 0 dim to 1 full: `active as u8` at rest, in
    /// between while a switch cross-fades ([`TabMotion::name`]).
    pub glow: f32,
    pub on_select: M,
    pub on_close: M,
}

impl<'a, M: Clone + 'static> HeaderTab<'a, M> {
    fn view(self, closable: bool, translucent_dark: Option<bool>) -> Element<'a, M> {
        // The close button's slot, kept on both sides so the label stays
        // centered and never moves when the button shows up.
        const SLOT: f32 = tokens::header::TAB_CLOSE_SLOT;
        let active = self.active;
        let glow = self.glow.clamp(0.0, 1.0);
        let close = |on_close: M| -> Element<'a, M> {
            let close_class = match translucent_dark {
                Some(dark) => translucent_flat_class(dark, 0.0, SLOT / 2.0),
                None => flat_class(0.0, SLOT / 2.0),
            };
            let button = widget::button::custom(widget::icon::from_name("window-close-symbolic").size(tokens::header::TAB_CLOSE_ICON))
                .width(SLOT)
                .height(SLOT)
                .padding(tokens::header::TAB_CLOSE_PAD)
                .class(close_class)
                .on_press(on_close);
            told::called_by(|| format!("Close {}", self.label), button)
        };
        let text = crate::text::body(self.label)
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .width(Length::Fill)
            .align_x(Horizontal::Center);
        // The name takes the pill's text color, dimmed by its glow.
        let name_alpha = NAME_DIM + (NAME_LIT - NAME_DIM) * glow;
        let slot = || -> Element<'a, M> { widget::Space::new().width(SLOT).into() };
        let content = widget::row::with_children(vec![slot(), text.into(), slot()])
            .padding([0.0, tokens::header::TAB_PAD_X])
            .height(CHIP_H)
            .align_y(Alignment::Center);
        // The active chip is drawn under the row, so it can move: the tab's
        // own plate only shows on hover (a touch on the active one).
        let rest_hover = if active { tokens::header::TAB_HOVER_ACTIVE } else { tokens::header::TAB_HOVER };
        let pill_style = move |alpha: f32| {
            move |t: &cosmic::Theme| {
                let mut s = match translucent_dark {
                    Some(dark) => translucent_flat_style(dark, alpha, CHIP_H / 2.0),
                    None => flat_style(alpha, CHIP_H / 2.0)(t),
                };
                s.text_color = s.text_color.map(|c| Color { a: c.a * name_alpha, ..c });
                s
            }
        };
        let pill = widget::button::custom(content)
            .width(Length::Fill)
            .height(CHIP_H)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, t| pill_style(0.0)(t)),
                disabled: Box::new(move |t| pill_style(0.0)(t)),
                hovered: Box::new(move |_, t| pill_style(rest_hover)(t)),
                pressed: Box::new(move |_, t| pill_style(rest_hover + tokens::header::TAB_PRESS_STEP)(t)),
            })
            .on_press(self.on_select);
        let pill = told::chosen(active, pill);
        let tab: Element<'a, M> = if !closable {
            pill
        } else {
            // The close button over a hovered tab, in the slot kept for it.
            let top = widget::row::with_children(vec![widget::Space::new().width(Length::Fill).into(), close(self.on_close)])
                .padding([0.0, tokens::header::TAB_PAD_X])
                .height(CHIP_H)
                .align_y(Alignment::Center);
            cosmic::iced::widget::hover(pill, top)
        };
        widget::container(tab).padding([0.0, TAB_GAP / 2.0]).width(Length::Fill).into()
    }
}

fn dimmed(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    let mut c = on_background(theme);
    c.a *= tokens::dim::INACTIVE_TAB;
    cosmic::iced::widget::text::Style { color: Some(c), ..Default::default() }
}

/// The shell's segmented control: a faint capsule track and a raised neutral
/// capsule thumb under the current item, never the accent.
pub fn segmented<'a, M: Clone + 'static>(items: Vec<(&'a str, bool, M)>) -> Element<'a, M> {
    let children = items
        .into_iter()
        .map(|(label, active, on_press)| {
            let text = crate::text::body(label).wrapping(Wrapping::None);
            let text = if active { text } else { text.class(cosmic::style::Text::Custom(dimmed)) };
            let seg = widget::container(text)
                .padding([0.0, tokens::segmented::ITEM_PAD_X])
                .center_y(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |theme| {
                    if !active {
                        return Default::default();
                    }
                    let mut thumb = on_background(theme);
                    thumb.a = if theme.cosmic().is_dark { tokens::segmented::THUMB_DARK } else { 0.0 };
                    let thumb = if theme.cosmic().is_dark { thumb } else { Color::WHITE };
                    let mut edge = on_background(theme);
                    edge.a = tokens::segmented::THUMB_EDGE;
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(thumb)),
                        border: Border {
                            radius: (SEG_H / 2.0 - tokens::segmented::INSET).into(),
                            width: 1.0,
                            color: edge,
                        },
                        shadow: cosmic::iced::Shadow {
                            color: Color::from_rgba(0.0, 0.0, 0.0, tokens::segmented::THUMB_SHADOW),
                            offset: cosmic::iced::Vector::new(0.0, tokens::segmented::THUMB_SHADOW_Y),
                            blur_radius: tokens::segmented::THUMB_SHADOW_BLUR,
                        },
                        ..Default::default()
                    }
                })));
            widget::mouse_area(seg).on_press(on_press).into()
        })
        .collect::<Vec<Element<'a, M>>>();
    widget::container(widget::row::with_children(children).height(Length::Fill))
        .padding(tokens::segmented::INSET)
        .height(SEG_H)
        .class(cosmic::style::Container::Custom(Box::new(|theme| {
            let mut track = on_background(theme);
            track.a = tokens::segmented::TRACK.get(theme.cosmic().is_dark);
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(track)),
                border: Border { radius: (SEG_H / 2.0).into(), ..Default::default() },
                ..Default::default()
            }
        })))
        .into()
}

const SEG_H: f32 = tokens::segmented::HEIGHT;

/// A slider in neutral tones: light fill, a small white knob (the shell's
/// control center size), faint rail.
pub fn slider_class() -> cosmic::style::iced::Slider {
    use cosmic::iced::widget::slider::{self, Catalog};
    use std::rc::Rc;
    fn neutral(theme: &cosmic::Theme, status: slider::Status) -> slider::Style {
        let mut s = Catalog::style(theme, &cosmic::style::iced::Slider::Standard, status);
        let mut filled = on_background(theme);
        use crate::tokens::neutral_slider as t;
        filled.a = t::FILL;
        let mut rail = on_background(theme);
        rail.a = t::RAIL;
        s.rail.backgrounds = (Background::Color(filled), Background::Color(rail));
        s.rail.width = t::RAIL_W;
        s.handle.shape = slider::HandleShape::Circle { radius: t::KNOB_RADIUS };
        s.handle.background = Background::Color(Color::WHITE);
        s.handle.border_width = if theme.cosmic().is_dark { 0.0 } else { t::KNOB_EDGE_W_LIGHT };
        s.handle.border_color = Color::from_rgba(0.0, 0.0, 0.0, t::KNOB_EDGE);
        s
    }
    cosmic::style::iced::Slider::Custom {
        active: Rc::new(|t| neutral(t, slider::Status::Active)),
        hovered: Rc::new(|t| neutral(t, slider::Status::Hovered)),
        dragging: Rc::new(|t| neutral(t, slider::Status::Dragged)),
    }
}

/// A thin vertical scrollbar with no rail, kept off the rounded corners.
pub fn thin_scrollbar() -> cosmic::iced::widget::scrollable::Direction {
    use cosmic::iced::widget::scrollable::{Direction, Scrollbar};
    // GNOME's overlay scrollbar: thin, hugging the edge, clear of the top
    // and bottom, shown only while scrolling (our iced's autohide).
    use tokens::scrollbar as t;
    Direction::Vertical(Scrollbar::new().width(t::WIDTH).scroller_width(t::WIDTH).margin(t::MARGIN).padding(t::PADDING).autohide(true))
}

/// GNOME's boxed list: rows on a card with a hairline edge and a soft
/// shadow (libadwaita `.boxed-list`). Add rows with `.add(...)`.
pub fn boxed_list<'a, M: Clone + 'static>() -> widget::ListColumn<'a, M> {
    widget::list_column().style(cosmic::style::Container::Custom(Box::new(card_style)))
}

/// A boxed list (or anything) under a group title, as in GNOME preferences.
pub fn group<'a, M: Clone + 'static>(title: &'a str, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    widget::column::with_children(vec![crate::text::headline(title).into(), content.into()])
        .spacing(tokens::list::GROUP_GAP)
        .into()
}

/// The card look shared by boxed lists and other raised surfaces.
pub fn card_style(theme: &cosmic::Theme) -> cosmic::iced::widget::container::Style {
    let cosmic = theme.cosmic();
    let dark = cosmic.is_dark;
    let mut edge = on_background(theme);
    edge.a = tokens::list::CARD_EDGE.get(dark);
    cosmic::iced::widget::container::Style {
        background: Some(Background::Color(cosmic.primary(theme.transparent).base.into())),
        text_color: Some(cosmic.primary(theme.transparent).on.into()),
        icon_color: Some(cosmic.primary(theme.transparent).on.into()),
        border: Border { radius: tokens::RADIUS_GROUP.into(), width: 1.0, color: edge },
        shadow: cosmic::iced::Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, tokens::list::CARD_SHADOW.get(dark)),
            offset: cosmic::iced::Vector::new(0.0, tokens::list::CARD_SHADOW_Y),
            blur_radius: tokens::list::CARD_SHADOW_BLUR,
        },
        ..Default::default()
    }
}

/// Parse `"ui_font_size"` from a `settings.json` object into a text scale over
/// macOS's 13 px body (`10.5..=18.0` px clamped, divided by `13.0`).
fn parse_saved_text_scale(val: &serde_json::Value) -> Option<f32> {
    let raw = val.get("ui_font_size")?.as_f64()?;
    raw.is_finite().then(|| (raw.clamp(10.5, 18.0) as f32) / 13.0)
}

/// The saved text scale over macOS's 13 px body from
/// `~/.config/lumeos/settings.json`'s `"ui_font_size"` (clamped to
/// `10.5..=18.0`, divided by `13.0`). Returns `None` if unset or unreadable.
pub fn saved_text_scale() -> Option<f32> {
    theme::settings().as_ref().and_then(parse_saved_text_scale)
}

/// The text scale that makes libcosmic's text the size of GNOME's.
///
/// libcosmic's body text is 14 px; our fork (branch lume) scales every text
/// size by `cosmic::font::set_text_scale` and leaves the rest of the
/// interface alone. The GNOME interface font (org.gnome.desktop.interface
/// font-name, in points, times text-scaling-factor) becomes a scale over
/// 14 px: "SF Pro Text 9.75" is 13 px, 0.93. None without gsettings.
pub fn gnome_text_scale() -> Option<f32> {
    gnome_interface_px().map(|px| px / 14.0)
}

/// The GNOME interface font in px (font-name in points times
/// text-scaling-factor): 13 at "SF Pro Text 9.75".
pub fn gnome_interface_px() -> Option<f32> {
    fn get(key: &str) -> Option<String> {
        let out = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", key])
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string())
    }
    let points: f32 = get("font-name")?.rsplit(' ').next()?.parse().ok()?;
    let factor: f32 = get("text-scaling-factor").and_then(|f| f.parse().ok()).unwrap_or(1.0);
    let px = points * 96.0 / 72.0 * factor;
    (6.0..=40.0).contains(&px).then_some(px)
}

/// Startup for every lume app: uses `~/.config/lumeos/settings.json`'s
/// `"ui_font_size"` first, falling back to GNOME's interface font size, and
/// keeps the interface itself at scale 1.0 (not the COSMIC_SCALE shared by
/// COSMIC apps).
pub fn settings(settings: cosmic::app::Settings) -> cosmic::app::Settings {
    if let Some(scale) = saved_text_scale() {
        // libcosmic's own widgets (buttons, fields) over its 14 px body;
        // lume's text styles over macOS's 13.
        cosmic::font::set_text_scale(scale * 13.0 / 14.0);
        text::set_scale(scale);
    } else if let Some(cosmic_scale) = gnome_text_scale() {
        cosmic::font::set_text_scale(cosmic_scale);
        text::set_scale(cosmic_scale * 14.0 / 13.0);
    }
    settings.scale_factor(1.0)
}

// ---------------------------------------------------------------------------
// GNOME (libadwaita) pieces, measured on Ptyxis: rows, lists, buttons, the
// view switcher, popovers; and a small animation helper.

/// Text at libadwaita's `.dim-label` opacity (55 %).
pub fn dim(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    let mut c = on_background(theme);
    c.a *= tokens::dim::LABEL;
    cosmic::iced::widget::text::Style { color: Some(c), ..Default::default() }
}

/// A libadwaita action row: title (and subtitle) on the left, `suffix` on
/// the right, at least 50 px tall.
pub fn row<'a, M: Clone + 'static>(
    title: impl Into<std::borrow::Cow<'a, str>> + 'a,
    subtitle: Option<&'a str>,
    suffix: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    let mut text = widget::column::with_capacity(2).push(crate::text::body(title));
    if let Some(sub) = subtitle {
        text = text.push(crate::text::subheadline(sub).class(cosmic::style::Text::Custom(dim)));
    }
    let body = widget::container(
        widget::row::with_children(vec![text.width(Length::Fill).into(), suffix.into()])
            .spacing(tokens::list::ROW_SPACING)
            .align_y(Alignment::Center),
    )
    .padding(tokens::list::ROW_PAD)
    .width(Length::Fill);
    // At least 50 px tall: an invisible strut beside the body.
    widget::row::with_children(vec![widget::Space::new().width(0).height(tokens::list::ROW_MIN_H).into(), body.into()])
        .align_y(Alignment::Center)
        .into()
}

/// A row with a switch; pressing anywhere on the row flips it, as in GNOME.
pub fn switch_row<'a, M: Clone + 'static>(
    title: &'a str,
    subtitle: Option<&'a str>,
    value: bool,
    on_toggle: impl Fn(bool) -> M + Clone + 'static,
) -> Element<'a, M> {
    let flip = on_toggle(!value);
    let switch = widget::toggler(value).on_toggle(on_toggle);
    widget::mouse_area(row(title, subtitle, switch)).on_press(flip).into()
}

/// A boxed list: the rows on a card, a hairline between them.
pub fn list<'a, M: Clone + 'static>(rows: Vec<Element<'a, M>>) -> Element<'a, M> {
    let mut column = widget::column::with_capacity(rows.len() * 2);
    let n = rows.len();
    for (i, r) in rows.into_iter().enumerate() {
        column = column.push(r);
        if i + 1 < n {
            column = column.push(
                widget::container(widget::Space::new())
                    .width(Length::Fill)
                    .height(1)
                    .class(cosmic::style::Container::Custom(Box::new(|theme| {
                        let mut c = on_background(theme);
                        c.a = tokens::list::DIVIDER;
                        cosmic::iced::widget::container::Style {
                            background: Some(Background::Color(c)),
                            ..Default::default()
                        }
                    }))),
            );
        }
    }
    widget::container(column)
        .width(Length::Fill)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(card_style)))
        .into()
}

fn flat_style(alpha: f32, radius: f32) -> impl Fn(&cosmic::Theme) -> widget::button::Style {
    move |theme| {
        let mut bg = on_background(theme);
        bg.a = alpha;
        let mut s = widget::button::Style::new();
        s.background = (alpha > 0.0).then_some(Background::Color(bg));
        s.border_radius = radius.into();
        s.icon_color = Some(on_background(theme));
        s.text_color = Some(on_background(theme));
        s
    }
}

/// A libcosmic button class with GNOME's flat look: `rest` alpha of the text
/// color at rest, a step more on hover and press.
pub fn flat_class(rest: f32, radius: f32) -> cosmic::style::Button {
    cosmic::style::Button::Custom {
        active: Box::new(move |_, t| flat_style(rest, radius)(t)),
        disabled: Box::new(move |t| {
            let mut s = flat_style(rest * tokens::list::FLAT_DISABLED_REST, radius)(t);
            s.icon_color = s.icon_color.map(|mut c| {
                c.a *= tokens::list::FLAT_DISABLED_ICON;
                c
            });
            s
        }),
        hovered: Box::new(move |_, t| flat_style(rest + tokens::list::FLAT_HOVER_STEP, radius)(t)),
        pressed: Box::new(move |_, t| flat_style(rest + tokens::list::FLAT_PRESS_STEP, radius)(t)),
    }
}

/// A small square-ish button with an icon, as GNOME's spin row − and +.
pub fn round_button<'a, M: Clone + 'static>(icon: &'static str, on_press: Option<M>) -> Element<'a, M> {
    use tokens::list as t;
    widget::button::custom(widget::icon::from_name(icon).size(t::ROUND_ICON))
        .width(t::ROUND)
        .height(t::ROUND)
        .padding(t::ROUND_PAD)
        .class(flat_class(t::ROUND_REST, t::ROUND_RADIUS))
        .on_press_maybe(on_press)
        .into()
}

/// GNOME's circular close button of dialogs.
pub fn close_button<'a, M: Clone + 'static>(on_press: M) -> Element<'a, M> {
    use tokens::list as t;
    widget::button::custom(widget::icon::from_name("window-close-symbolic").size(t::CLOSE_ICON))
        .width(t::CLOSE)
        .height(t::CLOSE)
        .padding(t::CLOSE_PAD)
        .class(flat_class(t::CLOSE_REST, t::CLOSE_RADIUS))
        .on_press(on_press)
        .into()
}

/// A value with − and + buttons (libadwaita spin row suffix).
pub fn spin<'a, M: Clone + 'static>(value: String, dec: Option<M>, inc: Option<M>) -> Element<'a, M> {
    widget::row::with_children(vec![
        crate::text::body(value).into(),
        round_button("list-remove-symbolic", dec),
        round_button("list-add-symbolic", inc),
    ])
    .spacing(tokens::list::SPIN_SPACING)
    .align_y(Alignment::Center)
    .into()
}

/// libadwaita's view switcher: icon and label per page, the current one on a
/// faint rounded plate.
pub fn view_switcher<'a, M: Clone + 'static>(items: Vec<(&'static str, &'a str, bool, M)>) -> Element<'a, M> {
    let children = items
        .into_iter()
        .map(|(icon, label, active, on_press)| {
            let content = widget::row::with_children(vec![
                widget::icon::from_name(icon).size(tokens::list::SWITCHER_ICON).into(),
                crate::text::emphasized(label, crate::text::Style::Body).into(),
            ])
            .spacing(tokens::list::SWITCHER_GAP)
            .align_y(Alignment::Center);
            widget::button::custom(content)
                .padding(tokens::list::SWITCHER_PAD)
                .class(flat_class(if active { tokens::list::SWITCHER_ON } else { 0.0 }, tokens::list::SWITCHER_RADIUS))
                .on_press(on_press)
                .into()
        })
        .collect::<Vec<Element<'a, M>>>();
    widget::row::with_children(children).spacing(tokens::list::SWITCHER_SPACING).align_y(Alignment::Center).into()
}

/// A popover card: card color, hairline edge, soft shadow, 6 px inset.
pub fn popover_card<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> widget::Container<'a, M, cosmic::Theme> {
    widget::container(content).padding(tokens::list::POPOVER_PAD).class(cosmic::style::Container::Custom(Box::new(|theme| {
        let cosmic = theme.cosmic();
        let mut edge = on_background(theme);
        edge.a = tokens::list::POPOVER_EDGE;
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(cosmic.primary(theme.transparent).base.into())),
            text_color: Some(on_background(theme)),
            icon_color: Some(on_background(theme)),
            border: Border { radius: tokens::RADIUS_POPOVER.into(), width: 1.0, color: edge },
            shadow: cosmic::iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, tokens::list::POPOVER_SHADOW),
                offset: cosmic::iced::Vector::new(0.0, tokens::list::POPOVER_SHADOW_Y),
                blur_radius: tokens::list::POPOVER_SHADOW_BLUR,
            },
            ..Default::default()
        }
    })))
}

/// A popover menu item: label left, accelerator dimmed right, hover plate.
pub fn menu_item<'a, M: Clone + 'static>(label: &'a str, accel: String, on_press: M) -> Element<'a, M> {
    let content = widget::row::with_children(vec![
        crate::text::body(label).width(Length::Fill).into(),
        crate::text::body(accel).class(cosmic::style::Text::Custom(dim)).into(),
    ])
    .spacing(tokens::list::MENU_ITEM_GAP)
    .align_y(Alignment::Center);
    widget::button::custom(content)
        .width(Length::Fill)
        .padding(tokens::list::MENU_ITEM_PAD)
        .class(flat_class(0.0, tokens::RADIUS_POPOVER - tokens::list::POPOVER_PAD))
        .on_press(on_press)
        .into()
}

/// A hairline separator inside popovers, with GNOME's 6 px of air.
pub fn separator<'a, M: 'a>() -> Element<'a, M> {
    widget::container(
        widget::container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(cosmic::style::Container::Custom(Box::new(|theme| {
                let mut c = on_background(theme);
                c.a = tokens::list::SEPARATOR;
                cosmic::iced::widget::container::Style { background: Some(Background::Color(c)), ..Default::default() }
            }))),
    )
    .padding([tokens::list::SEPARATOR_AIR, 0.0])
    .into()
}

/// A time-based ease for opening and closing things.
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    start: std::time::Instant,
    duration: std::time::Duration,
    opening: bool,
}

impl Anim {
    pub fn open(ms: u64) -> Self {
        Anim { start: std::time::Instant::now(), duration: std::time::Duration::from_millis(ms), opening: true }
    }
    pub fn close(ms: u64) -> Self {
        Anim { opening: false, ..Self::open(ms) }
    }
    pub fn opening(&self) -> bool {
        self.opening
    }
    /// 0 → 1 while opening, 1 → 0 while closing.
    pub fn value(&self) -> f32 {
        let t = (self.start.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        // Opening: fast start and a long soft landing (ease-out expo-like,
        // as GNOME and macOS settle things). Closing: a short ease-in, so
        // it leaves without lingering.
        if self.opening {
            if t >= 1.0 { 1.0 } else { 1.0 - 2f32.powf(-10.0 * t) }
        } else {
            1.0 - t * t
        }
    }
    pub fn running(&self) -> bool {
        self.start.elapsed() < self.duration
    }
}

/// Draws `content` at animation progress `p` (0 hidden, 1 in place):
/// faded by `p`, `dy` px off its place and at `from_scale` at 0, settling
/// as `p` reaches 1. Only the drawing moves (libcosmic's Motion, on our
/// iced's group opacity), so layout and input never jump.
pub fn appear<'a, M: 'a>(content: impl Into<Element<'a, M>>, p: f32, dy: f32, from_scale: f32) -> Element<'a, M> {
    if p >= 0.999 {
        return content.into();
    }
    widget::motion(content)
        .opacity(p)
        .passing(true)
        .offset(cosmic::iced::Vector::new(0.0, (1.0 - p) * dy))
        .scale(from_scale + (1.0 - from_scale) * p)
        .into()
}

/// A header button, GNOME style: flat, a round plate on hover, kept while
/// what it opens is open (`active`).
pub fn header_button<'a, M: Clone + 'static>(icon: widget::icon::Handle, active: bool, on_press: M) -> Element<'a, M> {
    use tokens::header as t;
    widget::button::custom(widget::icon::icon(icon).size(tokens::HEADER_ICON))
        .width(t::BUTTON)
        .height(t::BUTTON)
        .padding(t::BUTTON_PAD)
        .class(flat_class(if active { t::BUTTON_ON } else { 0.0 }, t::BUTTON_RADIUS))
        .on_press(on_press)
        .into()
}

fn translucent_ink(dark: bool) -> Color {
    if dark { tokens::glass::dark::FG } else { tokens::glass::light::FG }
}

fn translucent_flat_style(dark: bool, alpha: f32, radius: f32) -> widget::button::Style {
    let ink = translucent_ink(dark);
    let mut bg = ink;
    bg.a = alpha;
    let mut s = widget::button::Style::new();
    s.background = (alpha > 0.0).then_some(Background::Color(bg));
    s.border_radius = radius.into();
    s.icon_color = Some(Color { a: if dark { 0.86 } else { 0.82 }, ..ink });
    s.text_color = Some(ink);
    s
}

fn translucent_flat_class(dark: bool, rest: f32, radius: f32) -> cosmic::style::Button {
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| translucent_flat_style(dark, rest, radius)),
        disabled: Box::new(move |_| {
            let mut s = translucent_flat_style(dark, rest * tokens::list::FLAT_DISABLED_REST, radius);
            s.icon_color = s.icon_color.map(|mut c| {
                c.a *= tokens::list::FLAT_DISABLED_ICON;
                c
            });
            s
        }),
        hovered: Box::new(move |_, _| translucent_flat_style(dark, rest + tokens::list::FLAT_HOVER_STEP, radius)),
        pressed: Box::new(move |_, _| translucent_flat_style(dark, rest + tokens::list::FLAT_PRESS_STEP, radius)),
    }
}

/// A header button in a round glass capsule as tall as the tabs' capsule,
/// level with the tabs (Tahoe's Finder +): a veil on hover and press, kept
/// while what it opens is open (`active`).
pub fn header_round_button<'a, M: Clone + 'static>(icon: widget::icon::Handle, active: bool, on_press: M) -> Element<'a, M> {
    let button = widget::button::custom(widget::icon::icon(icon).size(tokens::ROUND_ICON))
        .width(tokens::TAB_H)
        .height(tokens::TAB_H)
        .padding((tokens::TAB_H - f32::from(tokens::ROUND_ICON)) / 2.0)
        .class(flat_class(if active { 0.10 } else { 0.0 }, tokens::TAB_H / 2.0))
        .on_press(on_press);
    glass::capsule(button, tab_glass_look(&cosmic::theme::active()))
        .height(tokens::TAB_H)
        .padding(0.0)
        .into()
}

/// Translucent frosted-glass round header button (`+`, preferences gear) for
/// unified translucent headers such as `lume-term`.
pub fn header_round_button_translucent<'a, M: Clone + 'static>(
    icon: widget::icon::Handle,
    active: bool,
    dark: bool,
    on_press: M,
) -> Element<'a, M> {
    let button = widget::button::custom(widget::icon::icon(icon).size(tokens::ROUND_ICON))
        .width(tokens::TAB_H)
        .height(tokens::TAB_H)
        .padding((tokens::TAB_H - f32::from(tokens::ROUND_ICON)) / 2.0)
        .class(translucent_flat_class(dark, if active { 0.10 } else { 0.0 }, tokens::TAB_H / 2.0))
        .on_press(on_press);
    glass::capsule(button, translucent_capsule_look(dark, false))
        .height(tokens::TAB_H)
        .padding(0.0)
        .into()
}

/// Our own symbolic icons, drawn thinner than the icon themes' (GNOME 47
/// weight): recolored to the text color like any symbolic icon.
pub mod icons {
    use cosmic::widget::icon::{self, Handle};

    fn svg(bytes: &'static [u8]) -> Handle {
        let mut h = icon::from_svg_bytes(bytes);
        h.symbolic = true;
        h
    }
    /// Three dots in a row: the main menu. Strokes here are 1.6 px, so
    /// they cover whole pixels at 1.25x.
    pub fn more() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="#2e3436"><circle cx="3.2" cy="8" r="1.6"/><circle cx="8" cy="8" r="1.6"/><circle cx="12.8" cy="8" r="1.6"/></g></svg>"##)
    }
    /// A plus: new tab, zoom in.
    pub fn add() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path fill="#2e3436" d="M7.2 2.4h1.6v4.8h4.8v1.6H8.8v4.8H7.2V8.8H2.4V7.2h4.8z"/></svg>"##)
    }
    /// A bin with its lid: clear a history, delete.
    pub fn trash() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="#2e3436" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M2.4 4.2h11.2"/><path d="M6 4V2.9a.9.9 0 0 1 .9-.9h2.2a.9.9 0 0 1 .9.9V4"/><path d="M3.7 4.4l.6 8.2a1.4 1.4 0 0 0 1.4 1.3h4.6a1.4 1.4 0 0 0 1.4-1.3l.6-8.2"/><path d="M6.6 7v4.2M9.4 7v4.2"/></g></svg>"##)
    }
    /// Two sheets: copy.
    pub fn copy() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><g fill="none" stroke="#2e3436" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><rect x="5.6" y="5.4" width="8" height="8.6" rx="1.8"/><path d="M3.6 10.6a1.4 1.4 0 0 1-1.2-1.4V3.8A1.8 1.8 0 0 1 4.200 2h4.600a1.400 1.400 0 0 1 1.400 1.200"/></g></svg>"##)
    }
    /// A thin minus: zoom out.
    pub fn remove() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path fill="#2e3436" d="M2 7.3h12v1.4H2z"/></svg>"##)
    }
}

/// A flat circular icon button (the popover's zoom − and +).
pub fn circle_button<'a, M: Clone + 'static>(icon: widget::icon::Handle, on_press: Option<M>) -> Element<'a, M> {
    use tokens::header as t;
    widget::button::custom(widget::icon::icon(icon).size(t::CIRCLE_ICON))
        .width(t::CIRCLE)
        .height(t::CIRCLE)
        .padding(t::CIRCLE_PAD)
        .class(flat_class(0.0, t::CIRCLE_RADIUS))
        .on_press_maybe(on_press)
        .into()
}

#[cfg(test)]
mod saved_scale_tests {
    use super::parse_saved_text_scale;
    use serde_json::json;

    #[test]
    fn parses_and_clamps_ui_font_size() {
        assert_eq!(parse_saved_text_scale(&json!({})), None);
        assert_eq!(parse_saved_text_scale(&json!({"ui_font_size": "14"})), None);
        assert!((parse_saved_text_scale(&json!({"ui_font_size": 13.0})).unwrap() - 1.0).abs() < 1e-6);
        assert!((parse_saved_text_scale(&json!({"ui_font_size": 14.0})).unwrap() - (14.0 / 13.0)).abs() < 1e-6);
        assert!((parse_saved_text_scale(&json!({"ui_font_size": 12.5})).unwrap() - (12.5 / 13.0)).abs() < 1e-6);
        assert!((parse_saved_text_scale(&json!({"ui_font_size": 6.0})).unwrap() - (10.5 / 13.0)).abs() < 1e-6);
        assert!((parse_saved_text_scale(&json!({"ui_font_size": 42.0})).unwrap() - (18.0 / 13.0)).abs() < 1e-6);
    }
}


#[cfg(test)]
mod framed_tests {
    use super::{framed, lights, unified};

    #[test]
    fn the_lights_line_up_with_the_compositors_and_files() {
        // lume-comp's title bar: BAR_OUTER_PADDING 9, buttons 14 (decorations.rs);
        // Files: LIGHTS_AT 9 (places.rs). The first centre 16 from the edge.
        assert_eq!(framed::LEFT + lights::SIZE / 2.0, 16.0);
        // In the 52 strip they sit in its middle (the row centres them).
        assert_eq!(framed::STRIP_H, unified::STRIP_H);
    }

    #[test]
    fn the_first_control_keeps_the_unified_toolbars_room_after_the_lights() {
        assert_eq!(framed::LIGHTS_W, 58.0);
        assert_eq!(framed::START_X - (framed::LEFT + framed::LIGHTS_W), unified::LIGHTS_W - unified::LIGHTS_END);
        assert!(framed::LIGHTS_SLOT >= framed::LIGHTS_W, "the lights overflow their slot");
    }
}
