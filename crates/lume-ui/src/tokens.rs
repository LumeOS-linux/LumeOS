//! Every visual value of lume-ui in one place: sizes, gaps, radii, mixes,
//! shadows and fixed colours of each widget (px, logical). The widgets read
//! them from here; what stays in the widgets is geometry (the SVG glyphs,
//! the rim's mesh) and arithmetic on these values. The design is set by the
//! owner's Gemini session (COMUM, 12/12): change a value here and every app
//! follows. `docs/valores-visuais.md` explains each one in plain Portuguese
//! (`scripts/visual-values-doc` writes it from this file).
//!
//! Three other places hold values of their own, each already one place:
//! the colour palette ([`crate::palette`]: the shell's colours, from the
//! theme and its opacity), the text styles ([`crate::text::Style`]: sizes,
//! line heights and weights) and the motion ([`crate::anim`]: durations and
//! curves).
//!
//! A mix (`f32` in `0..=1`) is how much of an ink goes over a base:
//! `palette::over(base, ink, mix)`. A [`Pair`] is a value for dark and for
//! light.

/// One value for the dark theme and one for the light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pair<T> {
    pub dark: T,
    pub light: T,
}

impl<T: Copy> Pair<T> {
    pub const fn get(&self, dark: bool) -> T {
        if dark { self.dark } else { self.light }
    }
}

const fn pair<T>(dark: T, light: T) -> Pair<T> {
    Pair { dark, light }
}

// ---------------------------------------------------------------------------
// GNOME (libadwaita) pieces, measured on Ptyxis

/// Every control: buttons, fields, segmented controls (LumeOS balanced corners).
pub const RADIUS_CTL: f32 = 10.0;
/// Selection in sidebars and lists, list rows, tabs.
pub const RADIUS_SELECTION: f32 = 9.0;
/// Cards, boxed lists, menus, small popups (LumeOS).
pub const RADIUS_GROUP: f32 = 14.0;
/// Dialogs and modals (LumeOS balanced window corner).
pub const RADIUS_DIALOG: f32 = 16.0;
/// Popovers (LumeOS balanced popover corner).
pub const RADIUS_POPOVER: f32 = 16.0;
/// Header bar height.
pub const HEADER_H: f32 = 40.0;
/// A header that only holds tabs and round buttons (lume-term): two px
/// shorter than Ptyxis (38 px), whose tabs sit in a bar of
/// their own below it; 4 above and below a `TAB_H` pill.
pub const HEADER_COMPACT_H: f32 = 36.0;
/// Header icon size.
pub const HEADER_ICON: u16 = 16;
/// A tab: a pill this tall (the height of Ptyxis' tabs and of macOS
/// Tahoe's Finder tab bar); round header buttons as wide.
pub const TAB_H: f32 = 28.0;
/// A tab's label size: Tahoe's Finder tabs (cap height 8).
pub const TAB_TEXT: f32 = 11.0;
/// A tab's width, at most: every tab has the same.
pub const TAB_W: f32 = 200.0;
/// A round header button's icon: our 16 px plus drawn at this size is
/// 10.5 across, as Tahoe's.
pub const ROUND_ICON: u16 = 15;
/// Room between the tabs' capsule and the new-tab button beside it.
pub const TAB_ADD_GAP: f32 = 4.0;
/// The tabs' capsule (track): its inset around the tabs, so the active
/// chip (TAB_H − 2 × this) and its close button stay inside it.
pub const TAB_INSET: f32 = 2.0;
/// The track's tone: the header's text color laid over the header at
/// this alpha (a tone below it in light, above it in dark).
pub const TAB_TRACK_TONES: [f32; 2] = [0.10, 0.06];
pub const TAB_TRACK: usize = 0;
/// The active chip and the round header buttons are the shell's glass
/// capsules (lume_ui::glass: its rim, its soft shadow).
pub const TAB_CHIP_TINT: f32 = 0.03;
/// On dark, the chip takes the card lifted by the text color at this alpha.
pub const TAB_CHIP_LIFT_DARK: f32 = 0.10;
/// Share of the capsule shadow's alpha on a 24 px chip in a 28 px track.
pub const TAB_GLASS_SHADOW: f32 = 0.5;

/// The header bar, its buttons and tabs (`header_*`, `HeaderTab`).
pub mod header {
    /// Around a header icon button's icon.
    pub const ICON_PAD: f32 = 7.0;
    /// A header's left and right room, as above and below a 30 button in
    /// the 40 bar.
    pub const SIDE: f32 = 5.0;
    /// Between a header's start, centre and end.
    pub const SPACING: f32 = 6.0;
    /// The current tab's pill: libadwaita's selected tab (`currentColor` at 10 %).
    pub const TAB_FILL: f32 = 0.10;
    /// Room between two pills.
    pub const TAB_GAP: f32 = 4.0;
    /// A tab's close button: its slot (kept on both sides), icon and inset.
    pub const TAB_CLOSE_SLOT: f32 = 20.0;
    pub const TAB_CLOSE_ICON: u16 = 12;
    pub const TAB_CLOSE_PAD: f32 = 4.0;
    /// A tab's label inset from its slots.
    pub const TAB_PAD_X: f32 = 4.0;
    /// A tab's plate under the pointer: the active one, another; pressed, a step more.
    pub const TAB_HOVER_ACTIVE: f32 = 0.04;
    pub const TAB_HOVER: f32 = 0.07;
    pub const TAB_PRESS_STEP: f32 = 0.05;
    /// A header round button (`header_round_button`): its plate when active
    /// and at rest.
    pub const ROUND_ACTIVE: f32 = 0.14;
    pub const ROUND_REST: f32 = 0.07;
    /// `header_button`: 30 square, inset 7, a round plate at 10 % while
    /// what it opens is open.
    pub const BUTTON: f32 = 30.0;
    pub const BUTTON_PAD: f32 = 7.0;
    pub const BUTTON_ON: f32 = 0.10;
    pub const BUTTON_RADIUS: f32 = 15.0;
    /// `circle_button` (the popover's zoom − and +): 34 round, icon 16 inset 9.
    pub const CIRCLE: f32 = 34.0;
    pub const CIRCLE_ICON: u16 = 16;
    pub const CIRCLE_PAD: f32 = 9.0;
    pub const CIRCLE_RADIUS: f32 = 17.0;
}

/// Dimmed text: libadwaita's inactive tab (60 %) and `.dim-label` (55 %).
pub mod dim {
    pub const INACTIVE_TAB: f32 = 0.6;
    pub const LABEL: f32 = 0.55;
}

/// The segmented control (`segmented`).
pub mod segmented {
    pub const HEIGHT: f32 = 32.0;
    /// Between the track and the thumb, all round.
    pub const INSET: f32 = 2.0;
    /// An item's left and right room.
    pub const ITEM_PAD_X: f32 = 14.0;
    /// The track: the text colour at this alpha.
    pub const TRACK: super::Pair<f32> = super::pair(0.08, 0.06);
    /// The thumb: the text colour at 16 % on dark, white on light; its edge
    /// (text colour) and shadow.
    pub const THUMB_DARK: f32 = 0.16;
    pub const THUMB_EDGE: f32 = 0.06;
    pub const THUMB_SHADOW: f32 = 0.18;
    pub const THUMB_SHADOW_Y: f32 = 1.0;
    pub const THUMB_SHADOW_BLUR: f32 = 3.0;
}

/// The neutral slider (`slider_class`): fill and rail in the text colour.
pub mod neutral_slider {
    pub const FILL: f32 = 0.55;
    pub const RAIL: f32 = 0.12;
    pub const RAIL_W: f32 = 4.0;
    pub const KNOB_RADIUS: f32 = 8.0;
    /// The knob's edge (black at this alpha), only on light.
    pub const KNOB_EDGE: f32 = 0.12;
    pub const KNOB_EDGE_W_LIGHT: f32 = 1.0;
}

/// GNOME's overlay scrollbar (`thin_scrollbar`, and `fast_wheel`'s own).
pub mod scrollbar {
    pub const WIDTH: f32 = 4.0;
    pub const MARGIN: f32 = 3.0;
    /// Clear of the rounded top and bottom.
    pub const PADDING: f32 = 8.0;
    /// `fast_wheel`: the scroller never shorter than this.
    pub const MIN_SCROLLER: f32 = 16.0;
}

/// Boxed lists, action rows, flat buttons, popovers (libadwaita).
pub mod list {
    use super::Pair;
    /// A group title over its list (`group`).
    pub const GROUP_GAP: f32 = 8.0;
    /// The card under a list (`card_style`): subtle 1px LumeOS edge and shadow.
    pub const CARD_EDGE: Pair<f32> = super::pair(0.09, 0.10);
    pub const CARD_SHADOW: Pair<f32> = super::pair(0.28, 0.08);
    pub const CARD_SHADOW_Y: f32 = 1.0;
    pub const CARD_SHADOW_BLUR: f32 = 6.0;
    /// The hairline between two rows (text colour).
    pub const DIVIDER: f32 = 0.07;
    /// An action row (`row`): at least this tall, its inset, and the gap to
    /// its suffix.
    pub const ROW_MIN_H: f32 = 50.0;
    pub const ROW_PAD: [f32; 2] = [8.0, 14.0];
    pub const ROW_SPACING: f32 = 12.0;
    /// A flat button's plate: a step more than at rest under the pointer,
    /// two pressed; disabled, half the rest and the icon at 35 %.
    pub const FLAT_HOVER_STEP: f32 = 0.07;
    pub const FLAT_PRESS_STEP: f32 = 0.14;
    pub const FLAT_DISABLED_REST: f32 = 0.5;
    pub const FLAT_DISABLED_ICON: f32 = 0.35;
    /// `round_button` (spin's − and +): 30 square, icon 16 inset 7, plate 8 %, radius 8.
    pub const ROUND: f32 = 30.0;
    pub const ROUND_ICON: u16 = 16;
    pub const ROUND_PAD: f32 = 7.0;
    pub const ROUND_REST: f32 = 0.08;
    pub const ROUND_RADIUS: f32 = 8.0;
    /// `close_button`: 28 round, icon 14 inset 7, plate 10 %.
    pub const CLOSE: f32 = 28.0;
    pub const CLOSE_ICON: u16 = 14;
    pub const CLOSE_PAD: f32 = 7.0;
    pub const CLOSE_REST: f32 = 0.10;
    pub const CLOSE_RADIUS: f32 = 14.0;
    /// `spin`: between the value and its buttons.
    pub const SPIN_SPACING: f32 = 8.0;
    /// `view_switcher`: icon, gap, inset, the current page's plate, radius,
    /// and between two pages.
    pub const SWITCHER_ICON: u16 = 16;
    pub const SWITCHER_GAP: f32 = 8.0;
    pub const SWITCHER_PAD: [f32; 2] = [6.0, 14.0];
    pub const SWITCHER_ON: f32 = 0.10;
    pub const SWITCHER_RADIUS: f32 = 8.0;
    pub const SWITCHER_SPACING: f32 = 6.0;
    /// `popover_card`: inset, edge (text colour), shadow.
    pub const POPOVER_PAD: f32 = 6.0;
    pub const POPOVER_EDGE: f32 = 0.08;
    pub const POPOVER_SHADOW: f32 = 0.18;
    pub const POPOVER_SHADOW_Y: f32 = 2.0;
    pub const POPOVER_SHADOW_BLUR: f32 = 12.0;
    /// `menu_item`: label to accelerator, inset; its plate's radius is the
    /// popover's less its inset.
    pub const MENU_ITEM_GAP: f32 = 24.0;
    pub const MENU_ITEM_PAD: [f32; 2] = [8.0, 12.0];
    /// `separator`: GNOME's 6 of air above and below, at 10 %.
    pub const SEPARATOR_AIR: f32 = 6.0;
    pub const SEPARATOR: f32 = 0.10;
}

/// Menus, the suite's one measure: macOS Tahoe's (the Go and Finder
/// menus, @2x captures read at @1x). Opaque card, no glass. The
/// highlight is the accent, full, with white text; shortcuts in grey. A
/// submenu cascades, its card's top at the row's top less `CARD_PAD`.
pub mod menu {
    /// A row, and its highlight, this tall.
    pub const ROW_H: f32 = 27.0;
    /// The card's edge to the highlight, on all four sides.
    pub const CARD_PAD: f32 = 6.0;
    /// The card's corners (macOS Tahoe generous continuous radius).
    pub const CARD_RADIUS: f32 = 16.0;
    pub const HIGHLIGHT_RADIUS: f32 = 8.0;
    /// The highlight's edge to the text, in a row without an icon (the
    /// text 16 from the card's edge).
    pub const TEXT_PAD_L: f32 = 11.0;
    /// A row with an icon: its column and the gap to the text (~41 from
    /// the edge).
    pub const ICON_COL: f32 = 16.0;
    pub const ICON_GAP: f32 = 9.0;
    /// The highlight's edge to the right end of a shortcut or of ›.
    pub const TEXT_PAD_R: f32 = 13.0;
    /// A separator: `SEP_GAP` above and below a `SEP_H` line (11 in all),
    /// indented to the text's column.
    pub const SEP_GAP: f32 = 5.0;
    pub const SEP_H: f32 = 1.0;
    pub const FONT: f32 = 13.0;
}

// ---------------------------------------------------------------------------
// The shell's pieces (lumeos's QML, measured)

/// Popover cards and their inner plates (`shell::card`).
pub mod card {
    use super::Pair;
    /// Popover card corner radius (LumeOS balanced corner).
    pub const RADIUS: f32 = 18.0;
    /// Popover card inner padding (`Theme.qml`: `ccPanelPadding: 14`).
    pub const PAD: f32 = 14.0;
    /// The card's edge width and its drop shadow (`popups.rs` `card_frame`).
    pub const EDGE_W: f32 = 1.0;
    pub const SHADOW_Y: f32 = 11.0;
    pub const SHADOW_BLUR: f32 = 30.0;
    /// Inner group plate radius (concentric with LumeOS card).
    pub const PLATE_RADIUS: f32 = 14.0;
    /// The plate's fill (text colour over the card) and its subtle LumeOS outline.
    pub const PLATE_FILL: Pair<f32> = super::pair(0.055, 0.035);
    pub const PLATE_EDGE: Pair<f32> = super::pair(0.08, 0.08);
    /// The plate's padding, top and bottom then left and right
    /// (`CcGroupCard.qml`: 15 / 18).
    pub const PLATE_PAD: [f32; 2] = [15.0, 18.0];
    /// A section title's height (`section_title`).
    pub const SECTION_TITLE_H: f32 = 18.0;
}

/// Popover rows (`shell::row`, `PopoverRow.qml`).
pub mod row {
    /// Default row height (`Theme.qml`: `popoverRowH: 32`).
    pub const HEIGHT: f32 = 32.0;
    /// A disabled row's text, detail and check: their colour at 40 % over the card.
    pub const DISABLED: f32 = 0.4;
    /// Between icon, label, detail, trailing and check.
    pub const SPACING: f32 = 10.0;
    /// The hover veil's radius and the inset inside it.
    pub const VEIL_RADIUS: f32 = 8.0;
    pub const INNER_PAD_X: f32 = 8.0;
    /// The row's margin inside the card (`leftMargin`/`rightMargin: 6`).
    pub const OUTER_PAD_X: f32 = 6.0;
    /// The check mark's size (`PopoverRow.qml`: 15 × 0.9).
    pub const CHECK: f32 = 14.0;
}

/// The dropdown (`shell::select`, `SettingsSelect.qml`).
pub mod select {
    use super::Pair;
    /// Field height (`SettingsSelect.qml`: `implicitHeight: 24`).
    pub const FIELD_HEIGHT: f32 = 24.0;
    /// Field corner radius (LumeOS floating control).
    pub const FIELD_RADIUS: f32 = 10.0;
    /// Open list corner radius (`Theme.qml`: `settingsRadius: 12`).
    pub const LIST_RADIUS: f32 = 12.0;
    /// Max list height before scrolling (`SettingsSelect.qml`: `Math.min(220, ...)`).
    pub const MAX_LIST_HEIGHT: f32 = 220.0;
    /// The field: dark rest and hover (text colour over the card), light
    /// hover (text colour over white); its edge (text colour over the fill).
    pub const FIELD_DARK_REST: f32 = 0.14;
    pub const FIELD_DARK_HOVER: f32 = 0.20;
    pub const FIELD_LIGHT_HOVER: f32 = 0.07;
    pub const FIELD_EDGE: Pair<f32> = super::pair(0.10, 0.10);
    pub const FIELD_EDGE_W: f32 = 1.0;
    /// The field's insets (`leftMargin 10`, `rightMargin 4..6`), the chevron
    /// and the gap before it.
    pub const FIELD_PAD_L: f32 = 10.0;
    pub const FIELD_PAD_R: f32 = 6.0;
    pub const CHEVRON: f32 = 16.0;
    pub const CHEVRON_GAP: f32 = 6.0;
    /// The open list: dark fill (text colour over the card; light is white),
    /// shadow alpha, offset and blur, vertical padding, gap under the field.
    pub const LIST_DARK_FILL: f32 = 0.08;
    pub const LIST_SHADOW: Pair<f32> = super::pair(0.25, 0.09);
    pub const LIST_SHADOW_Y: f32 = 2.0;
    pub const LIST_SHADOW_BLUR: f32 = 10.0;
    pub const LIST_PAD_Y: f32 = 6.0;
    pub const LIST_GAP: f32 = 4.0;
    pub const LIST_EDGE_W: f32 = 1.0;
}

/// The − / + stepper (`shell::stepper`, `SettingsStepper.qml`).
pub mod stepper {
    use super::Pair;
    /// Diameter of each round button (`Theme.qml`: `settingsStepperButtonW/H: 30`).
    pub const BUTTON_SIZE: f32 = 30.0;
    /// Light buttons: rest, hover, pressed (text colour over the card; dark
    /// takes the palette's button fills).
    pub const LIGHT_REST: f32 = 0.10;
    pub const LIGHT_HOVER: f32 = 0.16;
    pub const LIGHT_PRESSED: f32 = 0.22;
    /// The button's hairline (text colour over its fill), and its width.
    pub const EDGE: Pair<f32> = super::pair(0.07, 0.05);
    pub const EDGE_W: f32 = 0.5;
    /// Disabled: the number at 40 % over the card, the sign at 30 % over the button.
    pub const DISABLED_TEXT: f32 = 0.4;
    pub const DISABLED_SIGN: f32 = 0.30;
    /// The sign's size, the number's side inset, between number and buttons.
    pub const SIGN: f32 = 10.0;
    pub const VALUE_PAD_X: f32 = 4.0;
    pub const SPACING: f32 = 8.0;
}

/// The switch (`shell::switch`): the round one (`SettingsSwitch.qml`) and
/// Tahoe's (`.tahoe()`).
pub mod switch {
    use super::Pair;
    /// Normal switch size in px (`SettingsSwitch.qml`: 36 × 20).
    pub const NORMAL_SIZE: (f32, f32) = (36.0, 20.0);
    /// Popover (`onGlass`) switch size in px (`SettingsSwitch.qml`: 30 × 17).
    pub const COMPACT_SIZE: (f32, f32) = (30.0, 17.0);
    /// Menu-row (`mini`) switch size in px (`SettingsSwitch.qml`: 26 × 15).
    pub const MINI_SIZE: (f32, f32) = (26.0, 15.0);
    /// Knob inset inside the capsule track in px (`SettingsSwitch.qml`: `_inset: 2`).
    pub const KNOB_INSET: f32 = 2.0;
    /// Hover: white over the track on dark or when on, the text colour on
    /// light when off.
    pub const HOVER_LIGHTEN: f32 = 0.08;
    pub const HOVER_DARKEN: f32 = 0.06;
    /// Disabled: the track at half over the card; the knob white at 70 % over it.
    pub const DISABLED_TRACK: f32 = 0.5;
    pub const DISABLED_KNOB: f32 = 0.7;
    /// The track's hairline (text colour over the track) and its width.
    pub const TRACK_EDGE: Pair<f32> = super::pair(0.08, 0.05);
    pub const EDGE_W: f32 = 0.5;
    /// The knob's hairline (text colour over white) and shadow.
    pub const KNOB_EDGE: f32 = 0.08;
    pub const KNOB_SHADOW: Pair<f32> = super::pair(0.25, 0.12);
    pub const KNOB_SHADOW_Y: f32 = 1.0;
    pub const KNOB_SHADOW_BLUR: f32 = 2.0;

    /// LumeOS / macOS Tahoe 26 switch: 38 × 20 track with a 22 × 16 horizontal
    /// pill knob inset 2 px, high-contrast neutral off track.
    pub const TAHOE_SIZE: (f32, f32) = (38.0, 20.0);
    pub const TAHOE_KNOB: (f32, f32) = (22.0, 16.0);
    /// Menu rows: Tahoe's size scaled by 0.8.
    pub const TAHOE_MINI_SIZE: (f32, f32) = (30.4, 16.0);
    pub const TAHOE_MINI_KNOB: (f32, f32) = (17.6, 12.8);
    /// While pressed the knob stretches toward its travel, as AppKit's does.
    pub const TAHOE_PRESS_STRETCH: f32 = 4.0;
    /// The off track (and the Tahoe slider's empty part): clear contrast on
    /// both dark and light cards.
    pub const TAHOE_OFF: Pair<f32> = super::pair(0.30, 0.24);
    /// Hover: white over the track on dark or when on; black on light when off.
    pub const TAHOE_HOVER_LIGHTEN: f32 = 0.06;
    pub const TAHOE_HOVER_DARKEN: f32 = 0.04;
    /// The knob's shade on the track (black), its offset and blur.
    pub const TAHOE_KNOB_SHADOW: Pair<f32> = super::pair(0.30, 0.18);
    pub const TAHOE_KNOB_SHADOW_Y: f32 = 0.5;
    pub const TAHOE_KNOB_SHADOW_BLUR: f32 = 2.0;
}

/// The sliders (`shell::slider`): the round ones (`CcSlider.qml`,
/// `SettingsSlider.qml`) and Tahoe's (`slider::tahoe`).
pub mod slider {
    use super::Pair;
    /// Track thickness in px (`Theme.qml`: `ccSliderTrackHeight`, shared by CC and Settings).
    pub const TRACK_HEIGHT: f32 = 4.0;
    /// Control Center knob radius in px (`Theme.qml`: `ccSliderThumbW/H: 18`, `popups.rs`: 9.0).
    pub const CC_KNOB_RADIUS: f32 = 9.0;
    /// Settings slider knob radius in px (`Theme.qml`: `settingsSliderThumbSize: 16`).
    pub const SETTINGS_KNOB_RADIUS: f32 = 8.0;
    /// The round knob's hairline (the card's shadow colour at this alpha) and width.
    pub const KNOB_EDGE: f32 = 0.18;
    pub const KNOB_EDGE_W: f32 = 0.5;
    /// The Control Center row (`slider_row`): its height, the end icons'
    /// slots, between them and the slider.
    pub const CC_ROW_H: f32 = 24.0;
    pub const CC_ICON_SLOT: f32 = 22.0;
    pub const CC_SPACING: f32 = 8.0;
    /// The Settings slider's height (`SettingsSlider.qml`: max(18, thumb)).
    pub const SETTINGS_H: f32 = 18.0;

    /// LumeOS / macOS Tahoe 26 slider: 5 px track with a 22 × 15 pill thumb.
    pub const TAHOE_TRACK_H: f32 = 5.0;
    pub const TAHOE_KNOB: (f32, f32) = (22.0, 15.0);
    pub const TAHOE_TICK: f32 = 2.0;
    /// From the track's centre down to the ticks' centre.
    pub const TAHOE_TICK_DROP: f32 = 7.0;
    /// The widget's height: the knob and its shadow.
    pub const TAHOE_HEIGHT: f32 = 20.0;
    /// Disabled: everything at half over the card; the knob white at 70 %.
    pub const TAHOE_DISABLED: f32 = 0.5;
    pub const TAHOE_DISABLED_KNOB: f32 = 0.7;
    /// The ticks: white over a dark card, black over a light one.
    pub const TAHOE_TICK_INK: Pair<f32> = super::pair(0.30, 0.28);
    /// The knob's hairline (black), shadow (black), offset and blur.
    pub const TAHOE_KNOB_EDGE: f32 = 0.06;
    pub const TAHOE_KNOB_EDGE_W: f32 = 0.5;
    pub const TAHOE_KNOB_SHADOW: Pair<f32> = super::pair(0.35, 0.20);
    pub const TAHOE_KNOB_SHADOW_Y: f32 = 1.0;
    pub const TAHOE_KNOB_SHADOW_BLUR: f32 = 3.0;
}

/// LumeOS toolbar capsules (`glass`): crisp 30 px floating pills with 1 px
/// edge and soft float shadow (matches `.nav-group` in `docs/settings-lume.html`
/// and `.win-cap-group` in `docs/topbar-tahoe.html`).
pub mod glass {
    use cosmic::iced::Color;
    /// Capsule height (`30 px`, matching `.nav-group` / `.win-cap-group`).
    pub const CAPSULE_H: f32 = 30.0;
    /// Room between a capsule's edge and its first and last control.
    pub const CAPSULE_PAD: f32 = 3.0;
    /// A control inside a capsule: a crisp `24 px` button plate.
    pub const ITEM: f32 = 24.0;
    /// A control's side inset.
    pub const ITEM_PAD_X: f32 = 6.0;
    /// Between two controls of a group, on each side of the hairline.
    pub const GROUP_GAP: f32 = 1.5;
    /// The hairline's height: the control's, less 5 above and below.
    pub const DIVIDER_H: f32 = ITEM - 10.0;
    /// Calm LumeOS `--float-shadow` (offset 2, blur 6).
    pub const SHADOW_Y: f32 = 2.0;
    pub const SHADOW_BLUR: f32 = 6.0;
    /// A selected control (`toggle_button`): its plate deepens toward the
    /// ink under hover and press.
    pub const SELECTED_HOVER: f32 = 0.04;
    pub const SELECTED_PRESSED: f32 = 0.08;
    /// Where the rim's light comes from, in degrees (0 right, 90 up): the
    /// rim is brightest on the edges facing it and the opposite ones.
    pub const RIM_LIGHT: f32 = 135.0;

    /// Dark: LumeOS calm Sequoia/HyprOS surface + weak specular rim.
    pub mod dark {
        use super::Color;
        pub const FILL: Color = Color::from_rgb8(0x25, 0x28, 0x32);
        /// The rim (white): subtle LumeOS specular rim along the lit diagonal.
        pub const RIM_HI: f32 = 0.10;
        pub const RIM_LO: f32 = 0.03;
        pub const SHADOW: Color = Color::from_rgba8(0, 0, 0, 72.0 / 255.0);
        /// White over the fill: the hairline, hover and press plates.
        pub const DIVIDER: f32 = 0.10;
        pub const HOVER: f32 = 0.08;
        pub const PRESSED: f32 = 0.14;
        pub const FG: Color = Color::from_rgb8(0xF5, 0xF7, 0xFC);
    }

    /// Light: crisp white plate with subtle 1 px edge and calm LumeOS float shadow.
    pub mod light {
        use super::Color;
        pub const FILL: Color = Color::WHITE;
        /// The outline (black over the fill).
        pub const EDGE: f32 = 0.10;
        pub const RIM_HI: f32 = 0.34;
        pub const RIM_LO: f32 = 0.05;
        pub const SHADOW: Color = Color::from_rgba8(10, 20, 38, 0.08);
        /// Black over the fill: the hairline, hover and press plates.
        pub const DIVIDER: f32 = 0.09;
        pub const HOVER: f32 = 0.05;
        pub const PRESSED: f32 = 0.10;
        pub const FG: Color = Color::from_rgb8(0x14, 0x17, 0x1F);
    }
}

/// The unified toolbar (`unified`): LumeOS 52 px strip matching Settings & Files.
pub mod unified {
    use cosmic::iced::Color;
    /// The strip's height.
    pub const STRIP_H: f32 = 52.0;
    /// Kept free at the left end for the lights (hyprbars `unified_*`: 19 +
    /// three of 14, 9 apart, and room after them).
    pub const LIGHTS_W: f32 = 92.0;
    /// The window's corner radius with a unified toolbar (LumeOS balanced 16px).
    pub const CORNER_RADIUS: f32 = 16.0;
    /// The title's x, measured on TextEdit (F10). A document icon before it,
    /// when there is one, sits at `DOC_ICON_X`.
    pub const TITLE_X: f32 = 103.0;
    pub const DOC_ICON_X: f32 = 84.0;
    /// Room at the left end of a strip that has no lights over it.
    pub const START_PAD: f32 = 16.0;
    /// The right end: a capsule's room to the strip's edge, as at the top
    /// and bottom, plus this (`(52 - 30)/2 + 3 = 14`).
    pub const END_EXTRA: f32 = 3.0;
    /// Between the strip's items.
    pub const SPACING: f32 = 10.0;
    /// LumeOS strip & title colors (exact match to `docs/settings-lume.html`).
    pub const STRIP_DARK: Color = Color::from_rgb8(0x17, 0x19, 0x1F);
    pub const STRIP_LIGHT: Color = Color::from_rgb8(0xF5, 0xF7, 0xFB);
    pub const TITLE_DARK: Color = Color::from_rgb8(0xF5, 0xF7, 0xFC);
    pub const TITLE_LIGHT: Color = Color::from_rgb8(0x14, 0x17, 0x1F);
    pub const SUBTITLE: Color = Color::from_rgb8(0x84, 0x8C, 0x9B);
}

/// The window's traffic lights drawn by the app (`lights`).
pub mod lights {
    use cosmic::iced::Color;
    /// Exact match to `hyprbars.lua` (`size = 14`, `bar_button_padding = 8` → pitch 22, centre 26).
    pub const SIZE: f32 = 14.0;
    pub const PITCH: f32 = 22.0;
    /// The first light's centre, from the window's corner.
    pub const CENTRE: f32 = 26.0;
    /// LumeOS custom window controls (matching hyprbars.lua: #F4726A · #F6B26B · #8163D9).
    pub const CLOSE: Color = Color::from_rgb8(0xF4, 0x72, 0x6A);
    pub const MINIMIZE: Color = Color::from_rgb8(0xF6, 0xB2, 0x6B);
    pub const ZOOM: Color = Color::from_rgb8(0x81, 0x63, 0xD9);
    /// An inactive window's lights.
    pub const GREY_DARK: Color = Color::from_rgb8(0x4C, 0x4C, 0x4F);
    pub const GREY_LIGHT: Color = Color::from_rgb8(0xDC, 0xDC, 0xDE);
    /// Each light's edge (black) and its width.
    pub const EDGE: f32 = 0.18;
    pub const EDGE_W: f32 = 0.5;
    /// The glyphs' size and ink (black).
    pub const GLYPH: f32 = 8.0;
    pub const GLYPH_ALPHA: f32 = 0.55;
}

/// The fade at a scrolled list's edges (`shell::edge_fade`).
pub mod edge_fade {
    /// Default fade band height (`EdgeFade.qml`: `height: 28`).
    pub const HEIGHT: f32 = 28.0;
}
