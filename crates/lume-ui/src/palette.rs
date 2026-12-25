//! The shell's colours (services/Theme.qml) on light or dark, the accent and
//! the shell opacity knob (settings.json `shell_opacity`). One value, built
//! when one of them changes (`theme::subscription`, live), handed to every
//! surface and widget of the shell. Each token has both modes, as in
//! Theme.qml's `pick(light, dark)`.
//!
//! Flat and opaque at opacity 1: no blur anywhere. Translucent hairlines of
//! the QML are opaque mixes here, because iced mixes a translucent border
//! with the fill in straight alpha.

use cosmic::iced::{Color, Shadow, Vector};
use lume_tokens::values::palette as values;
use lume_tokens::{Ground, Ink, Pair, Paint, Set};

use crate::tokens::{self, color};

pub use crate::relief::{Edge, Lens, Relief};

/// Canonical text ink colors shared across every LumeOS desktop app.
pub const LIGHT_FG: Color = plain(values::FG.light);
pub const LIGHT_FG_SUBTLE: Color = plain(values::FG_SUBTLE.light);
pub const DARK_FG: Color = plain(values::FG.dark);
pub const DARK_FG_SUBTLE: Color = plain(values::FG_SUBTLE.dark);

/// The line around a window in the compositor, as it shows on light and on
/// dark (`shadow.rs`'s `line_alpha`): the outer line of a card's frame.
pub const FRAME_LINE_LIGHT: Color = plain(values::frame::LINE.light);
pub const FRAME_LINE_DARK: Color = plain(values::frame::LINE.dark);

/// A colour of the palette that is one by itself, before any accent or
/// opacity. The reader of `tokens.toml` refuses these as a mix (its `PLAIN`).
const fn plain(p: Paint) -> Color {
    match p {
        Paint::Color { opaque, .. } => color(opaque),
        _ => panic!("tokens.toml: this one has to be a plain colour"),
    }
}

/// The frame of the shell's cards (`frame.rs`): the line, and the rim
/// inside it, both opaque whatever the panel's opacity. A sheet of `nevoa`
/// has a line and no rim ([`FrameColors::rimless`]): `inner` is clear, and
/// `outer` is laid over the panel, as see-through as it is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameColors {
    pub outer: Color,
    pub inner: Color,
}

impl FrameColors {
    /// The frame of a panel of `panel`: the rim is the panel made opaque,
    /// some of the way to white (`[palette.frame]`).
    pub fn new(dark: bool, panel: Color) -> Self {
        Self::of(tokens::now(), dark, panel)
    }

    /// A line alone, `line` over the panel.
    pub fn line(line: Color) -> Self {
        Self { outer: line, inner: Color::TRANSPARENT }
    }

    pub fn rimless(&self) -> bool {
        self.inner.a <= 0.0
    }

    fn of(set: &Set, dark: bool, panel: Color) -> Self {
        let frame = &set.palette.frame;
        Self { outer: plain(frame.line.get(dark)), inner: over(Color { a: 1.0, ..panel }, Color::WHITE, frame.rim.get(dark)) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub accent: Color,
    /// Theme.shellAlpha: the knob itself (pills).
    pub shell: f32,
    /// Theme.surfaceAlpha: 1 − (1 − shell)², the panels and cards.
    pub surface: f32,
    /// The bar's panel and its bottom rule.
    pub panel: Color,
    pub rule: Color,
    /// The bar's pills.
    pub pill: Color,
    pub pill_edge: Color,
    pub pill_shadow: Color,
    /// A pill segment under the pointer.
    pub hover: Color,
    pub fg: Color,
    pub fg_subtle: Color,
    /// The active workspace pill.
    pub active_bg: Color,
    pub active_edge: Color,
    pub danger: Color,
    /// The workspace groups' divider.
    pub divider: Color,
    /// The popover/island card (Theme.ccPanelBg and friends).
    pub card: CardColors,
    /// A tile or row plate inside a card (Theme.ccCardBg), and under the
    /// pointer and pressed.
    pub plate: Color,
    pub plate_hover: Color,
    pub plate_pressed: Color,
    /// Buttons (Theme.buttonBg, buttonBgHover, buttonBgPressed).
    pub button: Color,
    pub button_hover: Color,
    pub button_pressed: Color,
    /// A slider's filled part (Theme.trackFilled).
    pub track_filled: Color,
    /// The chevron disc on a tile (Theme.chevronBg, chevronBgPressed).
    pub chevron: Color,
    pub chevron_pressed: Color,
    /// The stacked notifications' peek (Theme.notifPeekBg).
    pub notif_peek: Color,
    /// Text and icons on the accent or on a danger button (Theme.fgOnAccent).
    pub fg_on_accent: Color,
    /// The accent's soft fill and its hover (Theme.accentSoftBg/Hover), and
    /// its outline on a light tile (Theme.accentOutline).
    pub accent_soft: Color,
    pub accent_soft_hover: Color,
    pub accent_outline: Color,
    /// Good news: a full battery ring (Theme.success).
    pub success: Color,
    /// To be looked at, and not yet wrong.
    pub warn: Color,
    pub link: Color,
    /// List popouts (launcher, clipboard): the selected row, a glyph's
    /// disc, the separator between groups.
    pub selection: Color,
    pub glyph_bg: Color,
    pub separator: Color,
    /// A list row's veil in an ink, not fg (Theme.rowHoverBg, and pressed).
    pub row_veil: Color,
    pub row_veil_pressed: Color,
    /// Settings > Appearance > Popup transparency: how opaque a popup's card
    /// is once the popups' material is on (settings.json
    /// `popup_transparency`, with Blur on). None: off, every popup as before.
    pub popup_opacity: Option<f32>,
    /// What is pressed, dragged and typed in.
    pub control: ControlColors,
    /// A window's page and the buttons of its bar.
    pub window: WindowColors,
    pub sheet: SheetColors,
    pub avatar: AvatarColors,
    pub mark: MarkColors,
    pub picture: PictureColors,
    /// Of a dark wallpaper and of a light one, whatever the theme is.
    pub bar: Pair<BarColors>,
    /// The wallpaper of a login without one, top to bottom.
    pub wall: [Color; 3],
    /// What it writes on, which `sheet` and `card` set.
    pub place: Place,
    /// Its values are the set `nevoa`'s.
    pub nevoa: bool,
    /// The accent is one the user picked, not the set's.
    pub picked: bool,
    /// The popups' material, on the look of a popup ([`Palette::popup_look`])
    /// while it is on; None everywhere else.
    pub glass: Option<PopupGlass>,
    /// The set of tokens it was made of (`tokens::generation`).
    pub tokens: u64,
}

/// Unified frosted popup surface tokens shared by every LumeOS popup/menu
/// (`lume-bar` popovers, `lume-launcher-ui`, `lume-settings` dropdowns,
/// `lume-files` context menus), honouring `shell_opacity` and `blur_enabled`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopupSurface {
    pub bg: Color,
    pub edge: Color,
    pub shadow: Color,
    /// Made for the dark theme.
    pub dark: bool,
}

/// Unified popup alpha from `shell_opacity` (`0.5..=1.0`) and `blur_enabled`.
/// Stays `>= 0.68` when blur is enabled so real Kawase GPU blur engages cleanly
/// above both Hyprland's layer `ignore_alpha = 0.40` and `popups_ignorealpha = 0.65`.
pub fn popup_alpha(shell_opacity: f32, blur_enabled: bool) -> f32 {
    let shell = shell_opacity.clamp(0.0, 1.0);
    if blur_enabled {
        shell.clamp(0.68, 1.0)
    } else {
        // macOS Reduce Transparency rule: when blur is OFF, lock Layer-2
        // surfaces to 100% opaque so unblurred text never bleeds through.
        1.0
    }
}

/// Whether the cards of popups are opaque until the material is on them: in
/// `nevoa`, whose sheet is glass of its own values or solid; and in `hoje`
/// under a compositor whose glass is of others.
fn solid_cards(set: &Set) -> bool {
    set.nevoa() || lume_tokens::glass_foreign()
}

/// [`popup_alpha`] of a card without the material, with the tokens of `set`.
pub fn card_alpha(set: &Set, shell_opacity: f32, blur_enabled: bool) -> f32 {
    popup_alpha(shell_opacity, blur_enabled && !solid_cards(set))
}

impl PopupSurface {
    pub fn new(dark: bool, shell_opacity: f32, blur_enabled: bool) -> Self {
        Self::of(tokens::now(), dark, shell_opacity, blur_enabled)
    }

    /// Of the tokens of `set`.
    pub fn of(set: &Set, dark: bool, shell_opacity: f32, blur_enabled: bool) -> Self {
        let blur_enabled = blur_enabled && !solid_cards(set);
        let a = popup_alpha(shell_opacity, blur_enabled);
        let of = |p: Pair<Paint>, blurred| match p.get(dark) {
            Paint::Color { blurred: c, .. } if blurred => color(c),
            p => plain(p),
        };
        Self {
            bg: Color { a, ..of(set.palette.card.bg, blur_enabled) },
            edge: of(set.palette.popup.edge, blur_enabled),
            shadow: of(set.palette.card.shadow, true),
            dark,
        }
    }

    pub fn current(dark: bool) -> Self {
        let i = crate::theme::read();
        Self::new(dark, i.shell_opacity, i.blur_enabled).under_material(i.popup_opacity)
    }

    /// The menus of the shell's applications are of the popups' material in
    /// lume-comp once it is on (m2 of R-F70): lume-comp's glass under them is
    /// worked out for a card of the material's gray (246, or 34 in the dark
    /// theme: their tone is the theme's) as opaque as Popup transparency, so
    /// their card is that one, and their shadow stays under what lume-comp
    /// would take for a card.
    pub fn under_material(mut self, popup_opacity: Option<f32>) -> Self {
        if let Some(op) = popup_opacity {
            let grey = if self.dark { 34.0 / 255.0 } else { 246.0 / 255.0 };
            self.bg = Color::from_rgba(grey, grey, grey, op);
            self.shadow.a = self.shadow.a.min(popup_shadow_ceiling(op));
        }
        self
    }
}

/// The controls' colours (`[palette.control]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ControlColors {
    /// A raised control, top and bottom; under the pointer; pressed.
    pub top: Color,
    pub base: Color,
    pub hover: Color,
    pub pressed: Color,
    /// The veil of what is sunken or under the pointer, and a stronger one.
    pub fill: Color,
    pub fill_2: Color,
    /// `fill`, under a row of a sidebar's list that is pointed at: weaker with
    /// the plate of the chosen one, to be told from it.
    pub row_lit: Color,
    /// A row that is the chosen one, at rest, under the pointer and pressed.
    pub row_on: Color,
    pub row_on_hover: Color,
    pub row_on_pressed: Color,
    /// The options side by side: their track, and the thumb on the chosen
    /// one, with `line` around it.
    pub track: Color,
    pub thumb: Color,
    /// The faintest ink.
    pub ink_3: Color,
    /// The shadow at its edge, and the wider one under it.
    pub shadow: Color,
    pub contact: Color,
    /// The primary button's top, under the pointer and pressed; its base is
    /// the accent.
    pub accent_top: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    /// A slider's knob, top and bottom, and the hairline around what is
    /// typed in or dragged.
    pub knob_top: Color,
    pub knob_base: Color,
    pub line: Color,
    /// Around a button that is off, on a page.
    pub off_line: Color,
    /// What is written on the accent.
    pub on_accent: Color,
    /// The button of what cannot be undone: at rest, under the pointer,
    /// pressed, and what is written on it.
    pub danger_solid: Color,
    pub danger_hover: Color,
    pub danger_pressed: Color,
    pub on_danger_solid: Color,
    /// The soft plates: chosen, what stops or warns, good news.
    pub chosen: Color,
    pub chosen_line: Color,
    pub danger_soft: Color,
    pub success_soft: Color,
}

/// What is written on: it settles which inks read there. The widgets ask it;
/// a program writes with the palette it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Place {
    /// Nothing shows through.
    #[default]
    Solid,
    /// The sheet of a popup, with glass behind it.
    Sheet,
    /// A card on that sheet.
    Card,
    /// A window's own glass, its bar's and its side's: the compositor holds
    /// nothing there, whatever is behind ([`crate::sidebar::on_glass`]).
    Window,
}

/// A sheet and the card on it (`shell::sheet`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SheetColors {
    pub solid: Color,
    pub line: Color,
    pub shadow: Color,
    pub contact: Color,
    /// The card, with glass behind and on a solid sheet.
    pub card: Color,
    pub card_solid: Color,
    pub card_shadow: Color,
    pub card_contact: Color,
    /// Over the window, under a dialog.
    pub scrim: Color,
    /// Over the whole screen, while a part of it is chosen.
    pub scrim_capture: Color,
}

/// What is going on: a recording, a focus, music.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkColors {
    pub recording: Color,
    pub focus: Color,
    pub music: Color,
    /// White is written on these: Night Light on, Do Not Disturb on, the day
    /// it is, a capture's plate.
    pub warm: Color,
    pub dnd: Color,
    pub today: Color,
    pub capture: Color,
}

/// On a picture, whatever it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PictureColors {
    pub plate: Color,
    pub button: Color,
    pub ink: Color,
    /// Under what is chosen on the wallpaper, and the line round it.
    pub chosen: Color,
    pub chosen_line: Color,
}

/// On the bar, over the wallpaper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BarColors {
    pub ink: Color,
    pub ink_2: Color,
    pub veil: Color,
    pub hover: Color,
    pub on: Color,
    pub rule: Color,
    pub ws_on: Color,
    pub ws_line: Color,
    pub ws_shadow: Color,
    pub art_shadow: Color,
}

/// Behind a person's letter, and the letter (`shell::avatar`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AvatarColors {
    pub own: Color,
    pub other: Color,
    pub on_own: Color,
    pub on_other: Color,
}

/// A window's page and the buttons of its bar (`shell::window`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowColors {
    /// Opaque: the page, and the bar over it.
    pub page: Color,
    /// A sidebar where nothing shows through it, from the top of the window to
    /// its foot: never the page's.
    pub side: Color,
    /// Its gray with glass behind, opaque here, and the whole ink there.
    pub side_glass: Color,
    pub side_ink: Color,
    /// Its three buttons at rest, under the pointer and pressed, the one that
    /// closes then, and all of them in a window that has not the focus; and
    /// their signs.
    pub button: Color,
    pub button_over: Color,
    pub button_held: Color,
    pub button_close_over: Color,
    pub button_close_held: Color,
    pub button_off: Color,
    pub on_button: Color,
    pub on_button_off: Color,
    /// Of an app's own control in the bar, pressed; a close button that is not
    /// one of those under the pointer and pressed, and its × then.
    pub pressed: Color,
    pub close_hover: Color,
    pub close_pressed: Color,
    pub on_close: Color,
}

/// The cards' colours: the CC panel's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardColors {
    pub bg: Color,
    pub edge: Color,
    /// The frame of the card around a popover, a menu, the launcher
    /// (`frame.rs`); `edge` is the hairline of everything else.
    pub frame: FrameColors,
    pub shadow: Color,
    /// Hairlines between a card's sections.
    pub divider: Color,
    /// A slider's or a switch's empty track.
    pub track: Color,
    /// A list row's veil on hover and press (fg at 8 % and 12 %).
    pub row_hover: Color,
    pub row_pressed: Color,
}

/// `base` with `ink` laid over it at `a`, opaque as `base`.
pub fn over(base: Color, ink: Color, a: f32) -> Color {
    Color {
        r: base.r + (ink.r - base.r) * a,
        g: base.g + (ink.g - base.g) * a,
        b: base.b + (ink.b - base.b) * a,
        a: base.a,
    }
}

fn scale(c: Color, k: f32) -> Color {
    Color { r: (c.r * k).min(1.0), g: (c.g * k).min(1.0), b: (c.b * k).min(1.0), a: c.a }
}

impl Palette {
    /// The shell's palette now (`theme::current`): COSMIC's mode, the
    /// shell accent, settings.json's knob. Live: `theme::subscription`.
    pub fn current() -> Palette {
        crate::theme::current()
    }

    /// As `current`, with the knob given.
    pub fn from_theme(shell_opacity: f32) -> Palette {
        let i = crate::theme::read();
        Palette::new_with_blur(i.dark, i.accent, shell_opacity, i.blur_enabled)
    }

    pub fn new(dark: bool, accent: Color, shell_opacity: f32) -> Palette {
        Palette::new_with_blur(dark, accent, shell_opacity, shell_opacity < 0.995)
    }

    pub fn new_with_blur(dark: bool, accent: Color, shell_opacity: f32, blur_enabled: bool) -> Palette {
        // Before the set: one that comes in between is told again.
        let generation = tokens::generation();
        Palette { tokens: generation, ..Palette::of(tokens::now(), dark, accent, shell_opacity, blur_enabled) }
    }

    /// Of the tokens of `set`.
    pub fn of(set: &Set, dark: bool, accent: Color, shell_opacity: f32, blur_enabled: bool) -> Palette {
        let values = &set.palette;
        let shell = shell_opacity.clamp(0.0, 1.0);
        let surface = if blur_enabled { 1.0 - (1.0 - shell) * (1.0 - shell) } else { 1.0 };
        // Unified popup/card alpha across lume-bar, lume-launcher-ui and lume-settings.
        let glass = card_alpha(set, shell, blur_enabled);
        let panel_a = if blur_enabled { shell.clamp(0.50, 1.0) } else { 1.0 };
        let plate_a = if blur_enabled { shell } else { 1.0 };
        let with = |c: Color, a: f32| Color { a, ..c };
        // The three the others are laid over.
        let panel = with(plain(values.panel.get(dark)), panel_a);
        let pill = with(plain(values.pill.get(dark)), plate_a);
        let bg = with(plain(values.card.bg.get(dark)), glass);
        // What `tokens.toml` says a colour is made of, with this accent.
        let mixed = |p: Paint| match p {
            Paint::Color { opaque, blurred } => color(if blur_enabled { blurred } else { opaque }),
            Paint::Over { ground, ink, amount, alpha } => {
                let ground = match ground {
                    Ground::Panel => panel,
                    Ground::Pill => pill,
                    Ground::Card => bg,
                    Ground::Accent => with(accent, 1.0),
                    Ground::White => Color::WHITE,
                };
                let ink = match ink {
                    Ink::Color(c) => color(c),
                    Ink::Accent => accent,
                };
                let c = over(ground, ink, amount);
                with(c, alpha.unwrap_or(c.a))
            }
            Paint::Accent { scale: k, alpha } => with(scale(accent, k), alpha.unwrap_or(accent.a)),
        };
        let paint = |p: Pair<Paint>| mixed(p.get(dark));
        let bar = |dark: bool| {
            let (v, paint) = (&values.bar, |p: Pair<Paint>| mixed(p.get(dark)));
            BarColors {
                ink: paint(v.ink),
                ink_2: paint(v.ink_2),
                veil: paint(v.veil),
                hover: paint(v.hover),
                on: paint(v.on),
                rule: paint(v.rule),
                ws_on: paint(v.ws_on),
                ws_line: paint(v.ws_line),
                ws_shadow: paint(v.ws_shadow),
                art_shadow: paint(v.art_shadow),
            }
        };
        // LumeOS's own accent has a pair drawn for it.
        let own = accent == plain(values.accent.get(dark));
        // What is written on it is read under the pointer and pressed too.
        let on_accent = written_on(accent, paint(values.control.on_accent));
        let shade = |strength: f32, drawn: Pair<Paint>| if strength > 0.0 { away_from(on_accent, paint(drawn), strength) } else { paint(drawn) };
        Palette {
            dark,
            accent,
            shell,
            surface,
            panel,
            rule: paint(values.rule),
            pill,
            pill_edge: with(paint(values.pill_edge), plate_a),
            pill_shadow: paint(values.pill_shadow),
            hover: paint(values.hover),
            fg: paint(values.fg),
            fg_subtle: paint(values.fg_subtle),
            active_bg: paint(values.active_bg),
            active_edge: paint(values.active_edge),
            danger: paint(values.danger),
            divider: paint(values.divider),
            card: CardColors {
                bg,
                edge: paint(values.card.edge),
                frame: FrameColors::of(set, dark, bg),
                shadow: paint(values.card.shadow),
                divider: paint(values.card.divider),
                track: paint(values.card.track),
                row_hover: paint(values.card.row_hover),
                row_pressed: paint(values.card.row_pressed),
            },
            plate: with(paint(values.plate), plate_a),
            plate_hover: with(paint(values.plate_hover), plate_a),
            plate_pressed: with(paint(values.plate_pressed), plate_a),
            button: paint(values.button),
            button_hover: paint(values.button_hover),
            button_pressed: paint(values.button_pressed),
            track_filled: paint(values.track_filled),
            chevron: paint(values.chevron),
            chevron_pressed: paint(values.chevron_pressed),
            notif_peek: with(paint(values.notif_peek), surface),
            fg_on_accent: paint(values.fg_on_accent),
            accent_soft: paint(values.accent_soft),
            accent_soft_hover: paint(values.accent_soft_hover),
            accent_outline: paint(values.accent_outline),
            success: paint(values.success),
            warn: paint(values.warn),
            link: paint(values.link),
            selection: paint(values.selection),
            glyph_bg: paint(values.glyph_bg),
            separator: paint(values.separator),
            row_veil: paint(values.row_veil),
            row_veil_pressed: paint(values.row_veil_pressed),
            popup_opacity: None,
            control: ControlColors {
                top: paint(values.control.top),
                base: paint(values.control.base),
                hover: paint(values.control.hover),
                pressed: paint(values.control.pressed),
                fill: paint(values.control.fill),
                fill_2: paint(values.control.fill_2),
                row_lit: paint(values.control.fill),
                row_on: paint(values.control.row_on),
                row_on_hover: paint(values.control.row_on_hover),
                row_on_pressed: paint(values.control.row_on_pressed),
                track: paint(values.control.track),
                thumb: paint(values.control.thumb),
                ink_3: paint(values.control.ink_3),
                shadow: paint(values.control.shadow),
                contact: paint(values.control.contact),
                accent_top: paint(if own { values.control.own_top } else { values.control.accent_top }),
                accent_hover: if own { paint(values.control.own_hover) } else { shade(set.control.accent_lit, values.control.accent_hover) },
                accent_pressed: shade(set.control.accent_held, values.control.accent_pressed),
                knob_top: paint(values.control.knob_top),
                knob_base: paint(values.control.knob_base),
                line: paint(values.control.line),
                off_line: paint(values.control.off_line),
                on_accent,
                chosen: paint(values.control.chosen),
                chosen_line: paint(values.control.chosen_line),
                danger_solid: paint(values.control.danger_solid),
                danger_hover: paint(values.control.danger_hover),
                danger_pressed: paint(values.control.danger_pressed),
                on_danger_solid: paint(values.control.on_danger_solid),
                danger_soft: paint(values.control.danger_soft),
                success_soft: paint(values.control.success_soft),
            },
            window: WindowColors {
                page: paint(values.window.page),
                side: paint(values.window.side),
                side_glass: as_light(set.window.side_gray.get(dark) / 255.0),
                side_ink: paint(values.window.side_ink),
                button: paint(values.window.button),
                button_over: paint(values.window.button_over),
                button_held: paint(values.window.button_held),
                button_close_over: paint(values.window.button_close_over),
                button_close_held: paint(values.window.button_close_held),
                button_off: paint(values.window.button_off),
                on_button: paint(values.window.on_button),
                on_button_off: paint(values.window.on_button_off),
                pressed: paint(values.window.pressed),
                close_hover: paint(values.window.close_hover),
                close_pressed: paint(values.window.close_pressed),
                on_close: paint(values.window.on_close),
            },
            sheet: SheetColors {
                solid: paint(values.sheet.solid),
                line: paint(values.sheet.line),
                shadow: paint(values.sheet.shadow),
                contact: paint(values.sheet.contact),
                card: paint(values.sheet.card),
                card_solid: paint(values.sheet.card_solid),
                card_shadow: paint(values.sheet.card_shadow),
                card_contact: paint(values.sheet.card_contact),
                scrim: paint(values.sheet.scrim),
                scrim_capture: paint(values.sheet.scrim_capture),
            },
            avatar: AvatarColors {
                own: paint(values.avatar.own),
                other: paint(values.avatar.other),
                on_own: paint(values.avatar.on_own),
                on_other: paint(values.avatar.on_other),
            },
            mark: MarkColors {
                recording: paint(values.mark.recording),
                focus: paint(values.mark.focus),
                music: paint(values.mark.music),
                warm: paint(values.mark.warm),
                dnd: paint(values.mark.dnd),
                today: paint(values.mark.today),
                capture: paint(values.mark.capture),
            },
            picture: PictureColors {
                plate: paint(values.picture.plate),
                button: paint(values.picture.button),
                ink: paint(values.picture.ink),
                chosen: paint(values.picture.chosen),
                chosen_line: paint(values.picture.chosen_line),
            },
            bar: Pair { dark: bar(true), light: bar(false) },
            wall: [paint(values.wall.top), paint(values.wall.middle), paint(values.wall.bottom)],
            place: Place::Solid,
            nevoa: set.nevoa(),
            picked: !own,
            glass: None,
            tokens: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// The popups' material (F70, approved by the owner on 21/12 from its preview,
// bancada f70 `cena.html`, the `.novo` and `.escuro` rules).
//
// lume-comp draws the glass under a popup's card (`lume::glass::Tint`): what
// is behind, blurred at Settings > Appearance > Popup blur, a little more
// saturated, and only as clear as keeps black text readable. It counts on the
// card the client draws on it being a 246 gray (34 on the dark tone) exactly
// as opaque as Settings > Appearance > Popup transparency says, and it tells
// card from shadow by their opacity: a pixel of at least 0.85·op is card, one
// of at most 0.8·0.85·op only shadow ([`popup_shadow_ceiling`]).
//
// No fixed alpha of the bar's own: the card's opacity is the Settings one, as
// the Dock's is. Without the key (or with Blur off) nothing here is used and
// every popup looks as it did.
// ---------------------------------------------------------------------------

/// settings.json: how opaque a popup's card is, 0.2 to 1 (an OPACITY, as
/// `dock_transparency`; Settings shows it as a transparency). Its presence
/// turns the material on, in lume-comp and here.
pub const POPUP_TRANSPARENCY_KEY: &str = "popup_transparency";
/// settings.json: how strong the popups' blur is, 1 to 10 (lume-comp's own
/// steps for them; it reads it, the bar never does).
pub const POPUP_BLUR_KEY: &str = "popup_blur_strength";
/// What the owner chose (22/12): a card 0.55 opaque, 45 % transparency. It
/// was the Dock's 0.335 (21/12). lume-comp's `Tint::BASE`.
pub const POPUP_OPACITY_DEFAULT: f32 = lume_tokens::values::popup_glass::OPACITY;
/// Never quite clear, so that lume-comp's tint has a card to work with.
pub const POPUP_OPACITY_MIN: f32 = 0.2;
/// The owner's 60 % (22/12); it was 3. lume-comp's popups' line of `OWN_STRENGTH`.
pub const POPUP_BLUR_DEFAULT: u8 = lume_tokens::values::popup_glass::BLUR as u8;
pub const POPUP_BLUR_MAX: u8 = 10;

/// How opaque a popup's card is, from the value of settings.json
/// `popup_transparency`, as lume-comp reads it (`parse_shell_settings`):
/// `default` without the key, None (the popups without the material) with
/// something in it that is no number. For what is drawn,
/// [`crate::tone::popup_opacity`].
pub fn popup_opacity(value: Option<&serde_json::Value>, default: impl FnOnce() -> Option<f32>) -> Option<f32> {
    let Some(value) = value else { return default().map(|o| o.clamp(POPUP_OPACITY_MIN, 1.0)) };
    value.as_f64().filter(|v| v.is_finite()).map(|v| (v as f32).clamp(POPUP_OPACITY_MIN, 1.0))
}

/// The darkest a popup's shadow (or anything drawn outside its card) may be
/// with the card `opacity` opaque: lume-comp takes a pixel of at most
/// 0.8·0.85·op for shadow alone and glasses anything darker in part
/// (`card_alpha_for`, `glass_shape.frag`'s smoothstep). A twentieth under it,
/// so that rounding never crosses.
pub fn popup_shadow_ceiling(opacity: f32) -> f32 {
    0.8 * 0.85 * opacity * 0.95
}

/// The bar's surfaces whose card is of the popups' material: lume-comp's
/// `glass::is_popup` (its `POPUPS`, the ends of `POPUP_ENDINGS`, never one of
/// `WITHOUT`), so that the bar draws the card lume-comp expects. The top bar
/// itself (`lume_bar`) is one too, as lume-comp has it since 21/12.
pub fn is_popup_namespace(namespace: &str) -> bool {
    is_popup_of(namespace, tokens::now().nevoa())
}

fn is_popup_of(namespace: &str, nevoa: bool) -> bool {
    /// Opaque in `hoje`.
    const NEVOA: &[&str] = &["lume_display_identify", "lume_fps_hud"];
    const POPUPS: &[&str] = &[
        "lume_bar",
        "lume_control_centre",
        "lume_tray_flyout",
        "lume_tray_quit",
        "lume_notification_center",
        "lume_notification_popup",
        "lume_clipboard",
        "lume_emoji",
        "lume_ws_list",
        "lume_power_osd",
        "lume_projection_osd",
        "lume_volume_osd",
        "lume_brightness_osd",
        "lume_switcher",
        "lume_ws_preview",
        "lume_voice",
        "lume_decorations",
        "lume_clip_toast",
        "lume_launcher_rs",
    ];
    const ENDINGS: &[&str] = &["_island", "_popover", "_menu"];
    // Opaque, or over the whole screen (lume-comp's WITHOUT).
    const WITHOUT: &[&str] = &[
        "lume_island",
        "lume_island_banner",
        "lume_corner_frame",
        "lume_overview",
        "lume_screenshot",
        "lume_shot",
        "lume_shot_preview",
        "lume_arrange_wizard",
    ];
    namespace.starts_with("lume_")
        && !namespace.ends_with("_scrim")
        && !namespace.ends_with("_warm")
        && !WITHOUT.contains(&namespace)
        && (POPUPS.contains(&namespace) || (nevoa && NEVOA.contains(&namespace)) || ENDINGS.iter().any(|end| namespace.ends_with(end)))
}

/// The desktop's widgets (lume-desktop): a lens of lume-comp (F65) that it
/// tints like the popups, with a tone of its own, though they are no popup
/// (lume-comp does not tell their card from a shadow by its alpha).
pub const WIDGET_NAMESPACE: &str = "lume_desktop_widget";

/// The layer surfaces lume-comp tints like the popups and tells a tone
/// (`popup_tone` of its IPC): the popups, the desktop's widgets, and the
/// parts of the material in a surface of its own glass (the Dock's menu, the
/// launchpad's folders: `lume_surface_motion_v1.set_material_region`), whose
/// tone is `<namespace>/part`.
pub fn is_tinted_namespace(namespace: &str) -> bool {
    namespace == WIDGET_NAMESPACE
        || is_popup_namespace(namespace)
        || namespace.strip_suffix("/part").is_some_and(|of| of.starts_with("lume_") && !of.contains('/'))
}

/// Whether the layer of `namespace` has no glass under it while its popups'
/// material is off and their cards are solid ([`crate::tone::popups_solid`]).
/// Those of the material alone: one with a glass and a tint of its own (the
/// Dock, the island, Launchpad's veil) keeps it, and so does the top bar,
/// which is not a card and stays clear.
pub fn is_solid_namespace(namespace: &str) -> bool {
    is_tinted_namespace(namespace) && namespace != "lume_bar"
}

/// `a` to `b` by `t`, every channel (straight alpha).
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    // Exactly one or the other at the ends (no rounding on the way).
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

pub(crate) fn mix_shadow(a: Shadow, b: Shadow, t: f32) -> Shadow {
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    Shadow {
        color: mix(a.color, b.color, t),
        offset: a.offset + (b.offset - a.offset) * t.clamp(0.0, 1.0),
        blur_radius: a.blur_radius + (b.blur_radius - a.blur_radius) * t.clamp(0.0, 1.0),
    }
}

fn mix_relief(a: Relief, b: Relief, t: f32) -> Relief {
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    Relief {
        fill: [mix(a.fill[0], b.fill[0], t), mix(a.fill[1], b.fill[1], t), mix(a.fill[2], b.fill[2], t)],
        mid: a.mid + (b.mid - a.mid) * t.clamp(0.0, 1.0),
        ring: mix(a.ring, b.ring, t),
        top: mix(a.top, b.top, t),
        bottom: mix(a.bottom, b.bottom, t),
        wire: mix(a.wire, b.wire, t),
        shadows: [mix_shadow(a.shadows[0], b.shadows[0], t), mix_shadow(a.shadows[1], b.shadows[1], t)],
        lens: match (a.lens, b.lens) {
            (Some(x), Some(y)) => Some(Lens { tone: x.tone + (y.tone - x.tone) * t, ..x }),
            (x, y) => {
                if t < 0.5 {
                    x
                } else {
                    y
                }
            }
        },
    }
}

/// `ink` no fainter than `least`, and as it is where that is less.
pub fn no_fainter(ink: Color, least: f32) -> Color {
    Color { a: ink.a.max(least), ..ink }
}

/// `top` laid over `base`, both translucent: what the two make together.
pub fn atop(top: Color, base: Color) -> Color {
    let a = top.a + base.a * (1.0 - top.a);
    if a <= 0.0 {
        return Color::TRANSPARENT;
    }
    let ch = |t: f32, b: f32| (t * top.a + b * base.a * (1.0 - top.a)) / a;
    Color { r: ch(top.r, base.r), g: ch(top.g, base.g), b: ch(top.b, base.b), a }
}

/// `a` to `b` by `t` as a CSS gradient goes (premultiplied).
fn pmix(a: Color, b: Color, t: f32) -> Color {
    let alpha = a.a + (b.a - a.a) * t;
    if alpha <= 0.0 {
        return Color::TRANSPARENT;
    }
    let ch = |x: f32, y: f32| (x * a.a + (y * b.a - x * a.a) * t) / alpha;
    Color { r: ch(a.r, b.r), g: ch(a.g, b.g), b: ch(a.b, b.b), a: alpha }
}

fn ink(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

fn black(a: f32) -> Color {
    ink(Color::BLACK, a)
}

fn white(a: f32) -> Color {
    ink(Color::WHITE, a)
}

/// A shadow straight under what casts it.
pub(crate) fn shadow(y: f32, blur: f32, color: Color) -> Shadow {
    Shadow { color, offset: Vector::new(0.0, y), blur_radius: blur }
}

/// The colours, reliefs and shadows of the popups' material, on the light
/// tone, the dark one or on the way between them (`tone`, 0 to 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopupGlass {
    /// How opaque the card is (Settings > Appearance > Popup transparency).
    pub opacity: f32,
    /// 0 light, 1 dark; between while a popup turns ([`TONE_TURN`]).
    pub tone: f32,
    /// The card: a 246 gray (light) or a 34 gray (dark), `opacity` opaque.
    pub card: Color,
    /// Text: black at 0.86 and 0.60, white at 0.92 and 0.70 (0.69 the
    /// least for the dark tone's secondary text to keep 4.5:1 over the
    /// light glass under it, the preview's measure of 21/12).
    pub fg: Color,
    pub fg_subtle: Color,
    /// Secondary text on a bubble (a Control Center tile, the player,
    /// Display and Sound, the Wi-Fi's current network): the bubble lightens
    /// the dark glass under it, most at its top (white 0.17), so white at 0.82
    /// there for 4.5:1 over the dark glass at its brightest (lume-comp's
    /// ceiling, [`GLASS_DARK_Y`]); 0.70 read at 4.2:1 in the VM at 1.6 and
    /// 0.76 at 4.3:1 at the top (R-F70b, 22/12). The light tone's is its
    /// `fg_subtle`.
    pub fg_on_bubble: Color,
    /// A light ring one physical pixel wide just inside the card's edge.
    pub rim: Color,
    /// A dark ring one physical pixel wide just outside it, and the contact
    /// shadow: all under [`popup_shadow_ceiling`].
    pub wire: Color,
    pub contact: [Shadow; 2],
    /// Hairlines between a card's groups, and a menu's separator.
    pub divider: Color,
    pub separator: Color,
    /// A module on the card (a Control Center tile, the player, Display and
    /// Sound, the current network): a convex bubble of the same glass.
    pub bubble: Relief,
    /// The round well an icon sits in, off.
    pub disc: Relief,
    /// A slider's track, a little concave, and its white fill.
    pub track: Relief,
    pub fill: Relief,
    /// A text field: a sunken capsule (the Emoji picker's search).
    pub well: Relief,
    /// A segmented control's sunken track, and its active segment on it.
    pub segment: Relief,
    pub pill: Relief,
    /// The veils of a row or a bubble under the pointer, and pressed.
    pub hover: Color,
    pub pressed: Color,
    /// How the card's lens is drawn (`Framed::edge`): the widget's, or a
    /// topbar popup's softer one ([`PopupGlass::topbar`]).
    pub card_edge: Edge,
}

/// On the light tone, the veil under a bubble's, a segmented control's and a
/// field's fill: the card's 246 gray at 0.17.
pub const LIGHT_VEIL: Color = Color::from_rgba(246.0 / 255.0, 246.0 / 255.0, 246.0 / 255.0, 0.17);

/// How long a popup takes to turn from one tone to the other.
pub const TONE_TURN: std::time::Duration = std::time::Duration::from_millis(150);

impl PopupGlass {
    /// The material with the card `opacity` opaque, at `tone` (0 light, 1 dark).
    pub fn new(opacity: f32, tone: f32) -> PopupGlass {
        let opacity = opacity.clamp(POPUP_OPACITY_MIN, 1.0);
        let t = tone.clamp(0.0, 1.0);
        let c = |light: Color, dark: Color| mix(light, dark, t);
        let ceiling = popup_shadow_ceiling(opacity);
        let outside = |a: f32| black(a.min(ceiling));
        let gray = |v: u8, a: f32| ink(Color::from_rgb8(v, v, v), a);
        let light = PopupGlass::light(opacity, ceiling);
        let dark = PopupGlass::dark(opacity, ceiling);
        PopupGlass {
            opacity,
            tone: t,
            card: c(gray(246, opacity), gray(34, opacity)),
            fg: c(black(0.86), white(0.92)),
            fg_subtle: c(black(0.60), white(0.70)),
            fg_on_bubble: c(black(0.60), white(0.82)),
            rim: c(white(0.34), white(0.16)),
            wire: c(outside(0.08), outside(0.30)),
            contact: [
                mix_shadow(shadow(1.0, 1.5, outside(0.08)), shadow(1.0, 1.5, outside(0.10)), t),
                mix_shadow(shadow(2.0, 5.0, outside(0.06)), shadow(2.0, 5.0, outside(0.08)), t),
            ],
            divider: c(black(0.10), white(0.14)),
            separator: c(black(0.12), white(0.15)),
            bubble: mix_relief(light.bubble, dark.bubble, t),
            disc: mix_relief(light.disc, dark.disc, t),
            track: mix_relief(light.track, dark.track, t),
            fill: mix_relief(light.fill, dark.fill, t),
            well: mix_relief(light.well, dark.well, t),
            segment: mix_relief(light.segment, dark.segment, t),
            pill: mix_relief(light.pill, dark.pill, t),
            hover: c(black(0.06), white(0.08)),
            pressed: c(black(0.10), white(0.13)),
            card_edge: Edge::Widget,
        }
    }

    /// The reliefs of the light tone (`.novo`).
    fn light(opacity: f32, _ceiling: f32) -> PopupGlass {
        let none = Shadow::default();
        // Under what sits on the card, a veil of the card's own ink: the
        // glass behind shows ~17 % less colour through the bubbles, the
        // segmented control and the field (approved 21/12, `cc_folga`).
        let veil = |fill: [Color; 3]| fill.map(|c| atop(c, LIGHT_VEIL));
        PopupGlass {
            opacity,
            tone: 0.0,
            card: Color::TRANSPARENT,
            fg: Color::TRANSPARENT,
            fg_subtle: Color::TRANSPARENT,
            fg_on_bubble: Color::TRANSPARENT,
            rim: Color::TRANSPARENT,
            wire: Color::TRANSPARENT,
            contact: [none; 2],
            divider: Color::TRANSPARENT,
            separator: Color::TRANSPARENT,
            // White 0.40 at the top, 0.24 past the middle, 0.20 at the bottom;
            // a specular pixel on top (0.85), a fainter one below (0.22); a
            // light ring (0.30), a dark wire outside (0.06) and a short contact.
            // Its edge is the lens's line of light (approved 21/12, `#bordas`,
            // thinned in `aro_fino`): it takes the place of the ring and the wire.
            bubble: Relief {
                fill: veil([white(0.40), white(0.24), white(0.20)]),
                mid: 0.55,
                ring: white(0.30),
                top: white(0.85),
                bottom: white(0.22),
                wire: black(0.06),
                shadows: [shadow(1.0, 1.5, black(0.07)), shadow(2.5, 6.0, black(0.06))],
                lens: Some(Lens::raised(0.0)),
            },
            // The disc: black 0.075 under a white 0.30 → black 0.05 sheen.
            disc: Relief {
                fill: [
                    atop(white(0.30), black(0.075)),
                    atop(pmix(white(0.30), black(0.05), 0.5), black(0.075)),
                    atop(black(0.05), black(0.075)),
                ],
                mid: 0.5,
                ring: Color::TRANSPARENT,
                top: white(0.70),
                bottom: black(0.07),
                wire: Color::TRANSPARENT,
                shadows: [shadow(0.6667, 1.5, black(0.10)), none],
                lens: None,
            },
            // Concave: shaded along the top, a faint light pixel along the
            // bottom (0.22: at 0.35 it read as a line of its own).
            track: Relief {
                fill: [black(0.14), black(0.10), black(0.10)],
                mid: 0.35,
                ring: Color::TRANSPARENT,
                top: black(0.10),
                bottom: white(0.22),
                wire: Color::TRANSPARENT,
                shadows: [none, none],
                lens: None,
            },
            fill: Relief {
                fill: [Color::WHITE, Color::from_rgb8(0xFA, 0xFA, 0xFB), Color::from_rgb8(0xF6, 0xF6, 0xF7)],
                mid: 0.5,
                ring: Color::TRANSPARENT,
                top: Color::WHITE,
                bottom: Color::TRANSPARENT,
                wire: Color::TRANSPARENT,
                shadows: [shadow(0.6667, 1.0, black(0.12)), shadow(1.0, 3.0, black(0.14))],
                lens: None,
            },
            // A text field: flat, a faint ink, the lens sunken.
            well: Relief {
                fill: veil([black(0.055); 3]),
                mid: 0.5,
                ring: Color::TRANSPARENT,
                top: Color::TRANSPARENT,
                bottom: Color::TRANSPARENT,
                wire: Color::TRANSPARENT,
                shadows: [none, none],
                lens: Some(Lens::sunken(0.0)),
            },
            // A segmented control: rgba(120, 120, 128, 0.16) sunken, the
            // active segment white on it, a little raised.
            segment: Relief {
                fill: veil([ink(Color::from_rgb8(120, 120, 128), 0.16); 3]),
                mid: 0.5,
                ring: Color::TRANSPARENT,
                top: Color::TRANSPARENT,
                bottom: Color::TRANSPARENT,
                wire: Color::TRANSPARENT,
                shadows: [none, none],
                lens: Some(Lens::sunken(0.0)),
            },
            pill: Relief {
                fill: [white(0.94); 3],
                mid: 0.5,
                ring: Color::TRANSPARENT,
                top: Color::TRANSPARENT,
                bottom: Color::TRANSPARENT,
                wire: Color::TRANSPARENT,
                shadows: [shadow(0.625, 1.5, black(0.14)), none],
                lens: Some(Lens::raised(0.0)),
            },
            hover: Color::TRANSPARENT,
            pressed: Color::TRANSPARENT,
            card_edge: Edge::Widget,
        }
    }

    /// The reliefs of the dark tone (`.escuro.novo`).
    fn dark(opacity: f32, _ceiling: f32) -> PopupGlass {
        let none = Shadow::default();
        PopupGlass {
            bubble: Relief {
                fill: [white(0.17), white(0.13), white(0.09)],
                mid: 0.5,
                ring: white(0.08),
                top: white(0.22),
                bottom: Color::TRANSPARENT,
                wire: Color::TRANSPARENT,
                shadows: [shadow(0.6667, 1.5, black(0.20)), none],
                lens: Some(Lens::raised(1.0)),
            },
            disc: Relief {
                fill: [white(0.18), white(0.125), white(0.07)],
                mid: 0.5,
                ring: Color::TRANSPARENT,
                top: white(0.24),
                bottom: black(0.18),
                wire: Color::TRANSPARENT,
                shadows: [shadow(0.6667, 1.5, black(0.28)), none],
                lens: None,
            },
            track: Relief {
                fill: [atop(black(0.12), white(0.13)), white(0.13), white(0.13)],
                mid: 0.35,
                ring: Color::TRANSPARENT,
                top: black(0.30),
                bottom: white(0.07),
                wire: Color::TRANSPARENT,
                shadows: [none, none],
                lens: None,
            },
            fill: Relief {
                shadows: [shadow(0.6667, 1.0, black(0.30)), shadow(1.0, 3.0, black(0.30))],
                ..PopupGlass::light(opacity, _ceiling).fill
            },
            well: Relief {
                fill: [white(0.08); 3],
                lens: Some(Lens::sunken(1.0)),
                ..PopupGlass::light(opacity, _ceiling).well
            },
            segment: Relief {
                fill: [ink(Color::from_rgb8(120, 120, 128), 0.24); 3],
                lens: Some(Lens::sunken(1.0)),
                ..PopupGlass::light(opacity, _ceiling).segment
            },
            pill: Relief {
                fill: [white(0.20); 3],
                lens: Some(Lens::raised(1.0)),
                ..PopupGlass::light(opacity, _ceiling).pill
            },
            ..PopupGlass::light(opacity, _ceiling)
        }
    }

    /// The material of a topbar popup (the Control Center, Battery, Wi-Fi,
    /// Sound, Bluetooth, the chip's menu…; approved 21/12, `aro_fino`): the
    /// lens of every plate on it (the bubbles, the pill, the well, the
    /// segmented control) a line one physical pixel wide ([`Edge::Line`]),
    /// the card's lens softer ([`Edge::Soft`]). Opt-in where such a popup
    /// takes its look: the OSDs and the desktop's widgets keep the widget's
    /// lens.
    #[must_use]
    pub fn topbar(mut self) -> PopupGlass {
        for r in [&mut self.bubble, &mut self.disc, &mut self.track, &mut self.fill, &mut self.well, &mut self.segment, &mut self.pill] {
            r.lens = r.lens.map(|l| l.with_edge(Edge::Line));
        }
        self.card_edge = Edge::Soft;
        self
    }

    /// `accent` as the colour of text on this material ([`accent_text`]),
    /// at its tone.
    pub fn accent_text(&self, accent: Color) -> Color {
        // At rest only one side has weight: the other is not worked out.
        match self.tone {
            t if t <= 0.0 => accent_text(accent, false),
            t if t >= 1.0 => accent_text(accent, true),
            t => mix(accent_text(accent, false), accent_text(accent, true), t),
        }
    }

    /// A disc lit in `color` (the accent, or Always Active's orange): its
    /// own colour, a little lighter at the top and deeper at the bottom.
    pub fn lit_disc(&self, color: Color) -> Relief {
        let color = Color { a: 1.0, ..color };
        let t = self.tone;
        Relief {
            fill: [over(color, Color::WHITE, 0.12), color, over(color, Color::BLACK, 0.06)],
            mid: 0.5,
            ring: Color::TRANSPARENT,
            top: mix(white(0.40), white(0.30), t),
            bottom: mix(black(0.10), black(0.18), t),
            wire: Color::TRANSPARENT,
            shadows: [shadow(0.6667, 2.0, mix(black(0.16), black(0.30), t)), Shadow::default()],
            lens: None,
        }
    }
}

/// The OKLCH lightness text in the accent has at least on the dark tone's
/// glass, and at most on the light one's, whatever its contrast: the default
/// accent's approved variants (21/12). Text further off still is made so by
/// [`ACCENT_TEXT_CONTRAST`].
pub const ACCENT_TEXT_DARK_L: f32 = 0.654;
pub const ACCENT_TEXT_LIGHT_L: f32 = 0.509;

/// The contrast text in the accent keeps on the popups' glass at least (large
/// button text), against the glass as lume-comp has it since 21/12: the dark
/// one [`GLASS_DARK_Y`] luminance at most, the light one [`GLASS_LIGHT_Y`]
/// at least.
pub const ACCENT_TEXT_CONTRAST: f64 = 3.0;
pub const GLASS_DARK_Y: f64 = 0.06;
pub const GLASS_LIGHT_Y: f64 = 0.512;

/// The least contrast (WCAG, 1 to 21) a label keeps on an accent fill (a
/// button's): under it, it no longer reads. 2.5 is under white's on every
/// factory swatch (the least, #FF7043, 2.74) and on the obsidian island's
/// coral (2.79), which keep their white; a light accent (#FFD60A, 1.41) is
/// over it with the dark text (11.9).
pub const ON_ACCENT_CONTRAST: f64 = 2.5;

/// WCAG's contrast between two colours, their alphas aside: 1 to 21.
pub fn contrast(a: Color, b: Color) -> f64 {
    let y = |c: Color| luminance([c.r, c.g, c.b].map(|v| decode(f64::from(v))));
    let (a, b) = (y(a), y(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// What is written on an `accent` fill: white, as ever, unless it falls
/// under [`ON_ACCENT_CONTRAST`] there and the light theme's dark text reads
/// better (a light accent). The other side of [`accent_text`], the accent
/// written with: each leaves a colour that reads as it is. Only the island
/// and its pill take it for now; [`Palette::fg_on_accent`] stays white, as
/// it is also what is written on the danger red and on dark toolbars.
pub fn on_accent(accent: Color) -> Color {
    let white = contrast(Color::WHITE, accent);
    let ink = plain(tokens::now().palette.fg.light);
    if white < ON_ACCENT_CONTRAST && contrast(ink, accent) > white { ink } else { Color::WHITE }
}

/// `ink`, the token's, on an `accent` fill while it reads there (4.5:1);
/// else what [`on_accent`] says of an accent the user picked.
fn written_on(accent: Color, ink: Color) -> Color {
    if contrast(ink, accent) >= 4.5 { ink } else { on_accent(accent) }
}

/// An `accent` fill gone `strength` of the way from the `ink` on it, to black or
/// to white: that ink reads on it no worse.
fn away_from(ink: Color, accent: Color, strength: f32) -> Color {
    let [black, white] = [0.0, 1.0].map(as_light);
    over(accent, if contrast(ink, black) >= contrast(ink, white) { black } else { white }, strength)
}

/// `accent` as the colour of text (a «Scan», a link) on the popups' glass,
/// the dark tone's (`dark`) or the light one's: its hue and its chroma in
/// OKLCH, its lightness raised (dark) or lowered (light) as far as it takes
/// to read at [`ACCENT_TEXT_CONTRAST`] on that glass, and to
/// [`ACCENT_TEXT_DARK_L`] or [`ACCENT_TEXT_LIGHT_L`] at least; the chroma
/// lowered as little as it takes when that lightness has no such colour in
/// sRGB. An accent there already is kept as it is. The default accent
/// #3E86BE gives #4F97D0 and #1F6BA1.
pub fn accent_text(accent: Color, dark: bool) -> Color {
    let [l, a, b] = oklab(accent);
    // A gray's chroma is only the matrices' rounding: none, or it would tint
    // what it gives by a step (#919190 for #808080).
    let chroma = a.hypot(b);
    let (chroma, hue) = if chroma < 1e-6 { (0.0, 0.0) } else { (chroma, b.atan2(a)) };
    // As drawn: in 8 bits, which may take it under by a hair.
    let reads = |rgb: [f64; 3]| {
        let y = luminance(rgb.map(|x| decode((encode(x) * 255.0).round() / 255.0)));
        let ratio = if dark { (y + 0.05) / (GLASS_DARK_Y + 0.05) } else { (GLASS_LIGHT_Y + 0.05) / (y + 0.05) };
        ratio >= ACCENT_TEXT_CONTRAST
    };
    let bound = if dark { f64::from(ACCENT_TEXT_DARK_L) } else { f64::from(ACCENT_TEXT_LIGHT_L) };
    let past = |l: f64| if dark { l >= bound } else { l <= bound };
    if past(l) && reads(linear_srgb([l, a, b]).map(|x| x.clamp(0.0, 1.0))) {
        return accent;
    }
    // The bound, or as much further as it takes to read: lightness makes
    // luminance grow, whatever the chroma it can keep.
    let mut target = bound;
    if !reads(in_gamut(target, chroma, hue)) {
        let (mut near, mut far) = (bound, if dark { 1.0 } else { 0.0 });
        // 20 halvings are far finer than the 8 bits it is drawn in.
        for _ in 0..20 {
            let mid = (near + far) / 2.0;
            if reads(in_gamut(mid, chroma, hue)) { far = mid } else { near = mid }
        }
        target = far;
    }
    // In the 8 bits it was found to read in.
    let [r, g, b] = in_gamut(target, chroma, hue).map(|x| ((encode(x) * 255.0).round() / 255.0) as f32);
    Color { r, g, b, a: accent.a }
}

/// The least contrast (WCAG) of words.
pub const READS: f64 = 4.5;
/// And of a mark, or an icon.
pub const SEEN: f64 = 3.0;
/// The least there is left of a plate on a window's glass.
const FAINTEST: f32 = 1.0 / 3.0;

/// `ink` with a contrast of `least` on all of `under`: itself if it has it,
/// else its hue at the nearest lightness that does; `or`, where none does.
///
/// Over `glass`, `under` is only the worst of what there may be, and `or` the
/// whole ink: what reads there from its side of it reads on all the rest, and
/// from the other side it would be lost on some of it. On a popup that worst
/// is what lume-comp holds the glass to ([`Palette::worst_sheet`]), not white
/// or black themselves: at 70 % and less, were its `ceiling` and `floor` let
/// go, some of what is found here would not reach `least`.
fn readable(ink: Color, under: &[Color], least: f64, or: Color, glass: bool) -> Color {
    let light = |c: Color| contrast(c, as_light(0.0));
    let sided = |c: Color, u: Color| !glass || (light(c) > light(u)) == (light(or) > light(u));
    let reads = |c: Color| under.iter().all(|u| contrast(c, *u) >= least && sided(c, *u));
    if reads(ink) {
        return ink;
    }
    let [l, a, b] = oklab(ink);
    let chroma = a.hypot(b);
    let (chroma, hue) = if chroma < 1e-6 { (0.0, 0.0) } else { (chroma, b.atan2(a)) };
    // As it is drawn, in 8 bits.
    let at = |l: f64| {
        let [r, g, b] = in_gamut(l, chroma, hue).map(|x| ((encode(x) * 255.0).round() / 255.0) as f32);
        Color { r, g, b, a: ink.a }
    };
    let toward = |end: f64| {
        reads(at(end)).then(|| {
            let (mut near, mut far) = (l, end);
            for _ in 0..12 {
                let mid = (near + far) / 2.0;
                if reads(at(mid)) { far = mid } else { near = mid }
            }
            far
        })
    };
    match (toward(1.0), toward(0.0)) {
        (Some(up), Some(down)) => at(if up - l <= l - down { up } else { down }),
        (Some(only), None) | (None, Some(only)) => at(only),
        (None, None) => or,
    }
}

/// As light as `v`, 0 to 1.
fn as_light(v: f32) -> Color {
    Color::from_rgb(v, v, v)
}

/// `ink` with a contrast of `least` on all of `under`: itself if it has it,
/// else as little of the way to `whole` as it takes, or `whole`.
///
/// For an ink on glass of a program's own, `under` is that glass over both
/// ends of what there may be behind it, black and white. An ink between the
/// two could read on both and not on what is between them: it has to start on
/// the side `whole` is on. Where a [`Palette`] writes, it does this by itself
/// ([`Palette::on_row`], [`Palette::subtle_on`]).
pub fn toward(ink: Color, whole: Color, under: &[Color], least: f64) -> Color {
    // As it is drawn, in 8 bits.
    let at = |t: f32| {
        let c = mix(ink, whole, t);
        let bits = |v: f32| (v * 255.0).round() / 255.0;
        Color { r: bits(c.r), g: bits(c.g), b: bits(c.b), a: c.a }
    };
    let reads = |c: Color| under.iter().all(|u| contrast(c, *u) >= least);
    if reads(ink) {
        return ink;
    }
    if !reads(at(1.0)) {
        return whole;
    }
    let (mut near, mut far) = (0.0, 1.0);
    for _ in 0..8 {
        let mid = (near + far) / 2.0;
        if reads(at(mid)) { far = mid } else { near = mid }
    }
    at(far)
}

/// [`toward`] on `glass`, the colour and the opacity a program draws over what
/// it does not know: `ink` as it reads (`least`) with black behind it and with
/// white. `whole` is the ink of that glass's tone, and `ink` is of the same.
pub fn on_any_ground(ink: Color, whole: Color, glass: Color, least: f64) -> Color {
    toward(ink, whole, &[0.0, 1.0].map(|behind| over(as_light(behind), glass, glass.a)), least)
}

/// The colour of OKLCH lightness `l` and hue `hue`, with `chroma` or as much
/// of it as sRGB has at that lightness, in linear sRGB.
fn in_gamut(l: f64, chroma: f64, hue: f64) -> [f64; 3] {
    let at = |c: f64| linear_srgb([l, c * hue.cos(), c * hue.sin()]);
    let fits = |v: [f64; 3]| v.iter().all(|x| (-1e-6..=1.0 + 1e-6).contains(x));
    let mut c = chroma;
    if !fits(at(c)) {
        let (mut lo, mut hi) = (0.0, chroma);
        // 20 halvings are far finer than the 8 bits it is drawn in.
        for _ in 0..20 {
            let mid = (lo + hi) / 2.0;
            if fits(at(mid)) { lo = mid } else { hi = mid }
        }
        c = lo;
    }
    at(c).map(|x| x.clamp(0.0, 1.0))
}

/// WCAG's relative luminance of a linear sRGB colour.
fn luminance([r, g, b]: [f64; 3]) -> f64 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// sRGB's transfer, both ways.
fn decode(v: f64) -> f64 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn encode(v: f64) -> f64 {
    if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// A colour in OKLab (Björn Ottosson's matrices).
fn oklab(c: Color) -> [f64; 3] {
    let [r, g, b] = [c.r, c.g, c.b].map(|v| decode(f64::from(v.clamp(0.0, 1.0))));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

/// An OKLab colour in linear sRGB (out of [0, 1] when out of gamut).
fn linear_srgb([l, a, b]: [f64; 3]) -> [f64; 3] {
    let l_ = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m_ = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s_ = (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    [
        4.076_741_662_1 * l_ - 3.307_711_591_3 * m_ + 0.230_969_929_2 * s_,
        -1.268_438_004_6 * l_ + 2.609_757_401_1 * m_ - 0.341_319_396_5 * s_,
        -0.004_196_086_3 * l_ - 0.703_418_614_7 * m_ + 1.707_614_701_0 * s_,
    ]
}

impl Palette {
    /// Secondary text on a bubble of the popups' material
    /// ([`PopupGlass::fg_on_bubble`]), else `fg_subtle`.
    pub fn subtle_on_bubble(&self) -> Color {
        self.glass.map_or(self.fg_subtle, |g| g.fg_on_bubble)
    }

    /// The palette to write with straight on a popup's sheet.
    #[must_use]
    pub fn on_sheet(mut self) -> Palette {
        // Only the glass changes what reads; in `hoje`, nothing does.
        if self.glass.is_some() && self.nevoa && self.place == Place::Solid {
            self.place = Place::Sheet;
            if !self.dark {
                // The faintest ink does not read on the light glass.
                self.control.ink_3 = self.fg_subtle;
            }
            // The same inks are on the sheet and on its cards.
            self.see_through(&[Color::TRANSPARENT, self.sheet.card]);
        }
        self
    }

    /// The palette to write with on a card of that sheet.
    #[must_use]
    pub fn on_card(mut self) -> Palette {
        if self.place == Place::Sheet {
            self.place = Place::Card;
        }
        self
    }

    /// The palette to write with on a window's glass, where `tint` is all there
    /// is over what is behind it. How clear that is was chosen by the user: here
    /// the inks go as near the whole one as it takes to read on the worst there
    /// can be, and a plate under them is weakened where even the whole ink would
    /// not. Under some 64 % in the dark theme, and 54 % in the light one, the
    /// whole ink is under [`READS`] too: there it is what is written with.
    /// A sidebar that is solid is of a tone of its own, and its inks too.
    /// Itself on what is solid and of the sheet's, and in `hoje`.
    #[must_use]
    pub(crate) fn on_window(mut self, tint: Color) -> Palette {
        if !self.nevoa || self.place == Place::Window || (tint.a >= 1.0 && tint == self.sheet.solid) {
            return self;
        }
        self.place = Place::Window;
        self.card.bg = tint;
        let side = tint.a < 1.0 && Color { a: 1.0, ..tint } == self.window.side_glass;
        if side {
            self.fg = self.window.side_ink;
        }
        let was = self.control;
        self.see_through(&[Color::TRANSPARENT]);
        if side && self.dark && was.row_on.a > 0.0 {
            // As much of itself as is left of the chosen one's.
            let c = &mut self.control;
            c.row_lit.a = was.row_lit.a * (c.row_on.a / was.row_on.a);
        }
        self
    }

    /// The inks as near to themselves as it takes to read on each of `grounds`
    /// over the worst that may be behind, and the plates as strong as the
    /// whole ink still reads on.
    fn see_through(&mut self, grounds: &[Color]) {
        let was = *self;
        let c = &mut self.control;
        for plate in [&mut c.top, &mut c.base, &mut c.hover, &mut c.pressed, &mut c.fill, &mut c.fill_2, &mut c.row_lit, &mut c.row_on, &mut c.row_on_hover, &mut c.row_on_pressed, &mut c.track, &mut c.thumb, &mut c.chosen] {
            *plate = was.weakened(*plate, READS);
        }
        // Only a glyph is on these.
        let w = &mut self.window;
        w.pressed = was.weakened(w.pressed, SEEN);
        let plain = |ink: Color| was.on_plates(ink, grounds, READS, false);
        self.fg_subtle = plain(self.fg_subtle);
        self.control.ink_3 = plain(self.control.ink_3);
        (self.danger, self.success, self.warn) = (plain(self.danger), plain(self.success), plain(self.warn));
    }

    /// `plate`, as strong as the whole ink still reads on it (`least`), and
    /// never under [`FAINTEST`] of itself: it has to be seen too.
    fn weakened(&self, plate: Color, least: f64) -> Color {
        let at = |share: f32| Color { a: plate.a * share, ..plate };
        let reads = |c: Color| self.under(&[c], false).iter().all(|u| contrast(self.fg, *u) >= least);
        if reads(plate) {
            return plate;
        }
        let (mut near, mut far) = (FAINTEST, 1.0);
        if reads(at(near)) {
            for _ in 0..8 {
                let mid = (near + far) / 2.0;
                if reads(at(mid)) { near = mid } else { far = mid }
            }
        }
        at(near)
    }

    /// The ink of what is written in `color` on `plate`, soft: over glass, not
    /// every one of them reads. A red or a green there is made lighter or
    /// darker, as little as it takes to be read under the pointer too, and is
    /// still red or green; the whole ink is only for where that is not enough.
    /// The accent is that ink on a sheet and on a card, and one the user picked
    /// is made to read on a page.
    pub fn on_soft(&self, color: Color, plate: Color) -> Color {
        self.on_soft_plate(color, plate, true)
    }

    /// [`Palette::on_soft`], on a plate that has no veil under the pointer: a
    /// label's, a menu's line that closes.
    pub(crate) fn on_still(&self, color: Color, plate: Color) -> Color {
        self.on_soft_plate(color, plate, false)
    }

    /// The veils of a menu's row that is lit and of the same pressed
    /// (`[menu] lit`, `lit_pressed`): on a sheet clearer than the drawing's,
    /// only as strong as the whole ink still reads on.
    pub fn menu_veils(&self, set: &Set) -> [Color; 2] {
        [&set.menu.lit, &set.menu.lit_pressed].map(|a| self.weakened(Color { a: a.get(self.dark), ..self.fg }, READS))
    }

    /// The veil of a row that is pressed and is not the chosen one.
    pub fn row_pressed(&self) -> Color {
        if self.nevoa { self.control.pressed } else { self.control.fill_2 }
    }

    /// The secondary ink on `plate`, which over glass takes from what it reads.
    pub fn subtle_on(&self, plate: Color) -> Color {
        self.on_plates(self.fg_subtle, &[plate], READS, false)
    }

    /// `color`, written or drawn straight where this palette writes, on a row
    /// that takes the veil under the pointer: at `least` ([`READS`] for words,
    /// [`SEEN`] for a mark) in both, as near to itself as that lets it be.
    /// Itself on a page, but for an accent the user picked, and always in `hoje`.
    /// Not while the row is pressed, whose veil is a little stronger.
    pub fn on_row(&self, color: Color, least: f64) -> Color {
        self.on_plates(color, &[Color::TRANSPARENT], least, true)
    }

    /// The check of what is chosen, in a menu or in a list: the accent, at
    /// [`SEEN`] at rest, on what is under the pointer and on the plate of the
    /// row that is the chosen one, in one colour.
    pub fn mark(&self) -> Color {
        let c = &self.control;
        match self.place {
            // A page's, and `hoje`'s.
            Place::Solid => self.accent_text(),
            Place::Sheet | Place::Window => self.on_plates(self.accent, &[Color::TRANSPARENT, c.fill, c.top, c.base, c.row_on, c.row_on_hover, c.row_on_pressed], SEEN, false),
            Place::Card => self.on_plates(self.accent, &[Color::TRANSPARENT, c.fill, c.row_on, c.row_on_hover, c.row_on_pressed], SEEN, false),
        }
    }

    fn on_soft_plate(&self, color: Color, plate: Color, pointed: bool) -> Color {
        let on_glass = matches!(self.place, Place::Sheet | Place::Card);
        if self.nevoa && on_glass && color != self.accent {
            return if self.turning() { color } else { readable(color, &self.under(&[plate], pointed), READS, self.fg, true) };
        }
        let reads = match self.place {
            Place::Solid | Place::Window => true,
            Place::Sheet => self.dark && color != self.accent,
            Place::Card => !self.dark,
        };
        if reads {
            return self.on_plates(color, &[plate], READS, pointed);
        }
        if !(self.nevoa && self.picked && color == self.accent) || self.turning() {
            return self.fg;
        }
        // On the plate of an accent nearly as light as the whole ink (or as
        // dark, on the light one), a little more than that.
        toward(self.fg, as_light(self.far()), &self.under(&[plate], true), READS)
    }

    /// The same of an icon. On a page it is the word's, as one; over glass,
    /// where the word may not be in `color`, it still is, at 3:1.
    pub fn on_soft_icon(&self, color: Color, plate: Color) -> Color {
        if self.place == Place::Solid { self.on_soft(color, plate) } else { self.on_plates(color, &[plate], SEEN, true) }
    }

    /// The accent as the ring of the keyboard's focus is seen (3:1), on a page
    /// and on a card.
    pub fn focus_ink(&self) -> Color {
        self.on_plates(self.accent, &[Color::TRANSPARENT], SEEN, true)
    }

    /// `color` as it reads (`least`) on every one of `plates`, at rest and, if
    /// it is `pointed` at, under the pointer, where this palette writes.
    pub(crate) fn on_plates(&self, color: Color, plates: &[Color], least: f64, pointed: bool) -> Color {
        let picked = self.picked && color == self.accent;
        // Today's are as they are, and so are the drawing's on a page. A sheet
        // that is turning is read when it gets there.
        if !self.nevoa || (!picked && (self.place == Place::Solid || self.turning())) {
            return color;
        }
        let under = self.under(plates, pointed || (picked && least >= READS));
        if picked { readable(color, &under, least, self.fg, self.place != Place::Solid) } else { toward(color, self.fg, &under, least) }
    }

    /// Between the two tones of the glass.
    fn turning(&self) -> bool {
        self.glass.is_some_and(|g| g.tone > 0.0 && g.tone < 1.0)
    }

    /// What is seen under an ink on each of `plates`, where this palette
    /// writes, at rest and, if it is `pointed` at, under the pointer.
    pub(crate) fn under(&self, plates: &[Color], pointed: bool) -> Vec<Color> {
        let page = self.sheet.solid;
        let grounds = match self.place {
            // The page, and a card on it.
            Place::Solid => vec![page, over(page, self.sheet.card_solid, self.sheet.card_solid.a)],
            Place::Sheet => vec![self.worst_sheet()],
            Place::Window => vec![over(as_light(self.far()), self.card.bg, self.card.bg.a)],
            Place::Card => vec![over(self.worst_sheet(), self.sheet.card, self.sheet.card.a)],
        };
        let on = |ground: Color| {
            plates.iter().flat_map(move |plate| {
                let rest = over(ground, *plate, plate.a);
                let veiled = over(rest, self.control.fill, self.control.fill.a);
                [rest, if pointed { veiled } else { rest }]
            })
        };
        grounds.into_iter().flat_map(on).collect()
    }

    /// The end of light this theme's ink is on: 1 in the dark, 0 in the light.
    fn far(&self) -> f32 {
        f32::from(u8::from(self.dark))
    }

    /// The sheet over what it reads worst on: white under a dark one, black
    /// under a light one. Clearer than the drawing's, no worse than lume-comp
    /// lets the two together be ([popup_glass] `ceiling` and `floor`).
    fn worst_sheet(&self) -> Color {
        use lume_tokens::values::popup_glass::{CEILING, FLOOR};
        let bg = self.card.bg;
        let sheet = over(as_light(self.far()), bg, bg.a);
        let held = as_light(encode(f64::from(if self.dark { CEILING } else { FLOOR })) as f32);
        let past = if self.dark { sheet.r > held.r } else { sheet.r < held.r };
        if past { held } else { sheet }
    }

    /// `ink`, written or drawn on a plate that is off, where plate and ink
    /// fade as one to `share` of their opacity: the colour the two give over
    /// the card. Faded on its own, the ink would let the plate through too.
    pub fn off(&self, ink: Color, share: f32) -> Color {
        over(Color { a: 1.0, ..self.card.bg }, ink, ink.a * share)
    }

    /// The lines lume-hints lays over the whole screen, whatever is there.
    pub fn hint_line(&self) -> Color {
        if !self.nevoa {
            return self.pill_edge;
        }
        let t = &tokens::now().hint;
        Color { a: t.grid_alpha, ..over(self.sheet.solid, self.fg, t.grid_ink) }
    }

    /// The accent of an edge: of what has the focus, or takes what is dropped.
    /// On a window's glass it is seen as a mark is ([`Palette::mark`]).
    pub(crate) fn edge_accent(&self) -> Color {
        if self.place == Place::Window { self.mark() } else { self.accent }
    }

    /// The accent as the colour of text: on the popups' material
    /// ([`PopupGlass::accent_text`]) its variant for the glass's tone, else
    /// the accent itself.
    pub fn accent_text(&self) -> Color {
        if self.place == Place::Card && self.dark {
            return self.fg;
        }
        match self.glass {
            Some(g) if self.nevoa => self.on_plates(g.accent_text(self.accent), &[Color::TRANSPARENT], READS, false),
            Some(g) => g.accent_text(self.accent),
            // On a page, and on a raised control: a menu's line that is lit.
            None if self.nevoa => {
                let c = &self.control;
                self.on_plates(self.accent, &[Color::TRANSPARENT, c.top, c.base], READS, true)
            }
            None => self.accent,
        }
    }

    /// This palette with the popups' material on at `opacity` (None: off).
    #[must_use]
    pub fn with_popup_material(mut self, opacity: Option<f32>) -> Palette {
        self.popup_opacity = opacity.map(|o| o.clamp(POPUP_OPACITY_MIN, 1.0));
        self
    }

    /// The tone a popup has until told otherwise: the shell's.
    pub fn popup_tone(&self) -> f32 {
        if self.dark { 1.0 } else { 0.0 }
    }

    /// The look of a popup of the material, at `tone` (0 light, 1 dark):
    /// its card, text, plates, discs and tracks of the material. This very
    /// palette while the material is off.
    pub fn popup_look(&self, tone: f32) -> Palette {
        self.popup_look_of(tokens::now(), tone)
    }

    /// The same, with the tokens of `set`, those of this palette.
    pub fn popup_look_of(&self, set: &Set, tone: f32) -> Palette {
        let Some(opacity) = self.popup_opacity else { return *self };
        if self.nevoa {
            return self.sheet_look(set, opacity, tone);
        }
        let g = PopupGlass::new(opacity, tone);
        let mut p = *self;
        p.dark = g.tone >= 0.5;
        p.glass = Some(g);
        p.fg = g.fg;
        p.fg_subtle = g.fg_subtle;
        p.card = CardColors {
            bg: g.card,
            edge: g.rim,
            frame: FrameColors { outer: g.wire, inner: g.rim },
            shadow: g.contact[0].color,
            divider: g.divider,
            track: g.track.fill[1],
            row_hover: g.hover,
            row_pressed: g.pressed,
        };
        p.plate = g.bubble.fill[1];
        p.plate_hover = g.bubble.fill[0];
        p.plate_pressed = g.bubble.fill[2];
        p.pill = g.bubble.fill[1];
        p.pill_edge = g.bubble.ring;
        p.hover = g.bubble.fill[0];
        p.button = g.bubble.fill[1];
        p.button_hover = g.bubble.fill[0];
        p.button_pressed = g.bubble.fill[2];
        // The red of what cannot be undone is the same over glass; a plain
        // button there is the glass's.
        let red = |c: Color, plain: Color, glass: Color| if c == plain { glass } else { c };
        p.control = ControlColors {
            top: p.button,
            base: p.button,
            hover: p.button_hover,
            pressed: p.button_pressed,
            fill: g.hover,
            fill_2: g.pressed,
            row_lit: g.hover,
            row_on: p.button,
            row_on_hover: p.button_hover,
            row_on_pressed: p.button_pressed,
            thumb: p.button,
            ink_3: g.fg_subtle,
            danger_solid: red(self.control.danger_solid, self.button, p.button),
            danger_hover: red(self.control.danger_hover, self.button_hover, p.button_hover),
            danger_pressed: red(self.control.danger_pressed, self.button_pressed, p.button_pressed),
            danger_soft: p.button,
            success_soft: p.button,
            ..p.control
        };
        p.chevron = g.disc.fill[1];
        p.chevron_pressed = g.disc.fill[2];
        p.track_filled = Color::WHITE;
        p.notif_peek = g.bubble.fill[1];
        p.selection = g.hover;
        p.glyph_bg = g.disc.fill[1];
        p.separator = g.separator;
        p.row_veil = g.hover;
        p.row_veil_pressed = g.pressed;
        p.link = mix(Color::from_rgb8(0x1A, 0x6F, 0xD8), Color::from_rgb8(0x6E, 0xB2, 0xE8), g.tone);
        p
    }

    /// In `nevoa` a popup is drawn as anything else is, in the theme of its
    /// tone: only the sheet is the glass's. While it turns, the sheet and
    /// the inks go from one theme to the other and the rest changes half way.
    fn sheet_look(&self, set: &Set, opacity: f32, tone: f32) -> Palette {
        let factory = |dark: bool| plain(set.palette.accent.get(dark));
        // An accent the user picked is the same on both themes.
        let accent = |dark: bool| if self.accent == factory(self.dark) { factory(dark) } else { self.accent };
        let of = |dark: bool| Palette::of(set, dark, accent(dark), self.shell, true);
        let (light, dark) = (of(false), of(true));
        let mut g = PopupGlass::new(opacity, tone);
        let gray = |v: f32| Color { r: v / 255.0, g: v / 255.0, b: v / 255.0, a: g.opacity };
        let sheet = set.popup_glass.gray;
        let bg = mix(gray(sheet.light), gray(sheet.dark), g.tone);
        let fg = mix(light.fg, dark.fg, g.tone);
        let fg_subtle = mix(light.fg_subtle, dark.fg_subtle, g.tone);
        (g.card, g.fg, g.fg_subtle, g.fg_on_bubble) = (bg, fg, fg_subtle, fg_subtle);
        let p = if g.tone >= 0.5 { dark } else { light };
        let card = CardColors {
            bg,
            frame: FrameColors::line(p.sheet.line),
            shadow: p.sheet.shadow,
            ..p.card
        };
        Palette { card, fg, fg_subtle, glass: Some(g), popup_opacity: self.popup_opacity, tokens: self.tokens, ..p }
    }
}

#[cfg(test)]
mod popup_material {
    use super::*;

    /// With today's values, whichever were built in: `nevoa` draws a popup
    /// another way.
    fn today(dark: bool, accent: Color, shell: f32, blur: bool) -> Palette {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"hoje\"\n").unwrap().set;
        Palette::of(&set, dark, accent, shell, blur)
    }

    /// As little of the way as it takes: a step less does not read, what reads
    /// is itself, and where nothing does it is the whole ink.
    #[test]
    fn an_ink_goes_no_farther_to_the_whole_one_than_it_takes_to_read() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            let p = Palette::of(&set, dark, plain(set.palette.accent.get(dark)), 1.0, false);
            let gray = as_light(set.popup_glass.gray.get(dark) / 255.0);
            let under = [0.0, 1.0].map(|v| over(as_light(v), gray, 0.74));
            let least = |c: Color| under.iter().map(|u| contrast(c, *u)).fold(f64::MAX, f64::min);
            let ink = toward(p.success, p.fg, &under, READS);
            assert!(least(p.success) < READS, "dark {dark}: there is something to do");
            assert!((READS..READS + 0.15).contains(&least(ink)), "dark {dark}: {ink:?} is {:.2}", least(ink));
            assert_eq!(toward(ink, p.fg, &under, READS), ink);
            assert_eq!(toward(p.success, p.fg, &under, 21.0), p.fg);
            assert_eq!(on_any_ground(p.success, p.fg, Color { a: 0.74, ..gray }, READS), ink, "the same, of the glass");
        }
    }

    /// The sheet is the token's gray, as opaque as Settings says, and the
    /// rest is the theme's of its tone; half way it is between the two.
    #[test]
    fn in_nevoa_a_popup_is_the_theme_of_its_tone_on_a_sheet() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let of = |dark: bool, accent: Color| Palette::of(&set, dark, accent, 0.9, true);
        let own = |dark: bool| plain(set.palette.accent.get(dark));
        for shell_dark in [true, false] {
            let p = of(shell_dark, own(shell_dark)).with_popup_material(Some(0.7));
            for (tone, dark, gray) in [(0.0, false, 255), (1.0, true, 31)] {
                let look = p.popup_look_of(&set, tone);
                let theme = of(dark, own(dark));
                assert_eq!(look.card.bg.into_rgba8()[..3], [gray; 3]);
                assert_eq!((look.card.bg.a, look.dark), (0.7, dark));
                assert_eq!((look.fg, look.fg_subtle, look.accent, look.control), (theme.fg, theme.fg_subtle, own(dark), theme.control));
                // The line is laid on the sheet. No rim: one over the sheet
                // would be more opaque than it.
                assert_eq!(look.card.frame, FrameColors::line(theme.sheet.line));
            }
            let half = p.popup_look_of(&set, 0.5);
            assert!(half.card.bg.r > 0.2 && half.card.bg.r < 0.9);
            // One the user picked is the same on both tones.
            let blue = Color::from_rgb8(0x33, 0x74, 0xEE);
            let p = of(shell_dark, blue).with_popup_material(Some(0.7));
            assert_eq!([0.0, 1.0].map(|t| p.popup_look_of(&set, t).accent), [blue; 2]);
        }
    }

    /// An accent the user picked, on glass of any opacity: it reads on the
    /// worst there may be behind it and on the other end as well, or it is the
    /// whole ink. (At the nearest lightness it was a dark blue at 65 % and less
    /// in the dark, lost over anything dark.)
    #[test]
    fn in_nevoa_a_picked_accent_goes_to_the_whole_ink_on_glass() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for accent in [0x006ECE, 0xFFD60A, 0x222222_u32] {
            let accent = Color::from_rgb8((accent >> 16) as u8, (accent >> 8) as u8, accent as u8);
            for (dark, opacity) in [true, false].into_iter().flat_map(|d| [0.92, 0.86, 0.7, 0.65, 0.6, 0.5, 0.3_f32].map(|o| (d, o))) {
                let base = Palette::of(&set, dark, accent, 1.0, true);
                let sheet = base.with_popup_material(Some(opacity)).popup_look_of(&set, base.popup_tone()).on_sheet();
                let gray = set.popup_glass.gray.get(dark) / 255.0;
                let window = base.on_window(Color { r: gray, g: gray, b: gray, a: opacity });
                for p in [sheet, sheet.on_card(), window] {
                    let c = &p.control;
                    let glass = over(as_light(1.0 - p.far()), p.card.bg, p.card.bg.a);
                    let best = if p.place == Place::Card { over(glass, p.sheet.card, p.sheet.card.a) } else { glass };
                    for (what, ink, plate, least) in [
                        ("mark", p.mark(), Color::TRANSPARENT, SEEN),
                        ("on_row, a mark", p.on_row(accent, SEEN), Color::TRANSPARENT, SEEN),
                        ("on_row, words", p.on_row(accent, READS), Color::TRANSPARENT, READS),
                        ("on_soft", p.on_soft(accent, c.chosen), c.chosen, READS),
                    ] {
                        let at = format!("{accent:?} dark {dark} {opacity} {:?} {what}: {ink:?}", p.place);
                        let worst = p.under(&[plate], what != "mark").into_iter().map(|u| contrast(ink, u)).fold(f64::MAX, f64::min);
                        assert!(worst >= least || ink == p.fg || ink == as_light(p.far()), "{at} is {worst:.2} over the worst");
                        let seen = contrast(ink, over(best, plate, plate.a));
                        assert!(seen >= least, "{at} is {seen:.2} over the other end");
                        let light = |c: Color| contrast(c, as_light(0.0));
                        let sided = p.under(&[plate], what != "mark").into_iter().all(|u| (light(ink) > light(u)) == dark);
                        assert!(sided, "{at} is on the whole ink's side");
                    }
                }
            }
        }
    }

    /// Everything written on a popup, over whatever is behind it: words at
    /// 4.5, marks at 3, or in the whole ink, which nothing reads better than.
    /// At the factory's opacity none has to go that far.
    #[test]
    fn in_nevoa_every_ink_of_a_popup_reads_over_what_may_be_behind() {
        // How dark and how light a sheet may get is agreed with lume-comp, and
        // is of the set both were built with.
        if lume_tokens::values::VISUAL != "nevoa" {
            return;
        }
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let behind = [0xFFFFFF, 0x000000, 0xB0522D, 0x2D5FB0, 0xE8C070, 0x808080_u32].map(|c| Color::from_rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8));
        for dark in [false, true] {
            let own = plain(set.palette.accent.get(dark));
            for (accent, opacity) in [own, Color::from_rgb8(0x00, 0x6E, 0xCE)].into_iter().flat_map(|a| [0.92, 0.86, 0.7_f32].map(|o| (a, o))) {
                let page = Palette::of(&set, dark, accent, 1.0, true).with_popup_material(Some(opacity));
                let sheet = page.popup_look_of(&set, page.popup_tone()).on_sheet();
                for p in [sheet, sheet.on_card()] {
                    let c = &p.control;
                    let none = Color::TRANSPARENT;
                    for (what, ink, was, plate, least) in [
                        ("fg", p.fg, page.fg, none, READS),
                        ("fg on fill", p.fg, page.fg, c.fill, READS),
                        ("fg_subtle", p.fg_subtle, page.fg_subtle, none, READS),
                        ("ink_3", c.ink_3, page.control.ink_3, none, READS),
                        ("danger", p.danger, page.danger, none, READS),
                        ("success", p.success, page.success, none, READS),
                        ("warn", p.warn, page.warn, none, READS),
                        ("subtle on fill", p.subtle_on(c.fill), page.fg_subtle, c.fill, READS),
                        ("accent_text", p.accent_text(), accent, none, READS),
                        ("danger soft", p.on_soft(p.danger, c.danger_soft), page.danger, c.danger_soft, READS),
                        ("mark", p.mark(), accent, none, SEEN),
                        ("focus", p.focus_ink(), accent, none, SEEN),
                        ("mark on the chosen", p.mark(), accent, c.row_on, SEEN),
                        ("mark on it pointed", p.mark(), accent, c.row_on_hover, SEEN),
                        ("mark on it pressed", p.mark(), accent, c.row_on_pressed, SEEN),
                        ("a menu's row", p.fg, page.fg, p.menu_veils(&set)[0], READS),
                        ("the same pressed", p.fg, page.fg, p.menu_veils(&set)[1], READS),
                        ("a chosen row", p.fg, page.fg, c.row_on, READS),
                        ("the same pressed", p.fg, page.fg, c.row_on_pressed, READS),
                        ("what is faint on it", p.on_plates(p.fg_subtle, &[c.row_on, c.row_on_pressed], READS, false), page.fg_subtle, c.row_on, READS),
                    ] {
                        let ground = |b: &Color| {
                            let glass = over(*b, p.card.bg, p.card.bg.a);
                            let card = if p.place == Place::Card { over(glass, p.sheet.card, p.sheet.card.a) } else { glass };
                            over(card, plate, plate.a)
                        };
                        let [now, before] = [ink, was].map(|ink| behind.iter().map(|b| contrast(ink, ground(b))).fold(f64::MAX, f64::min));
                        let hex = |c: Color| c.into_rgba8()[..3].iter().map(|v| format!("{v:02X}")).collect::<String>();
                        let at = format!("dark {dark} accent {} {opacity} {:?} {what}: {} {before:.2} -> {} {now:.2}", hex(accent), p.place, hex(was), hex(ink));
                        println!("INK {at}");
                        // Nothing is lighter than the whole ink: on a dark
                        // card at 0.7 it is what there is, 3.86.
                        assert!(now >= least || (ink == p.fg && opacity < 0.86 && now >= 3.8), "{at}");
                        assert!(what != "danger soft" || ink != p.fg || opacity < 0.86, "still red: {at}");
                    }
                }
            }
        }
    }

    /// In every accent Settings offers, the owner's, the factory's and the ends
    /// of what may be typed: what is written on it is read under the pointer and
    /// pressed as it is at rest, and each is told from the one before.
    #[test]
    fn in_nevoa_an_accent_fill_goes_away_from_its_ink() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let of = |h: u32| Color::from_rgb8((h >> 16) as u8, (h >> 8) as u8, h as u8);
        let near = |a: Color, b: Color| (a.r - b.r).abs().max((a.g - b.g).abs()).max((a.b - b.b).abs()) <= 1.01 / 255.0;
        let picked = [
            0x0088FF, 0x3E86BE, 0x009688, 0x4CAF50, 0xFF7043, 0xE53935, 0xE91E63, 0x7E57C2, 0x607D8B, 0x006ECE, 0x0000FF, 0x001040, 0xFFD60A,
            0xF0E0A0, 0x808080, 0xFFFFFF, 0x000000_u32,
        ];
        for dark in [false, true] {
            let own = plain(set.palette.accent.get(dark));
            for accent in [own].into_iter().chain(picked.map(of)) {
                let c = Palette::of(&set, dark, accent, 1.0, false).control;
                let [rest, lit, held] = [accent, c.accent_hover, c.accent_pressed].map(|fill| contrast(c.on_accent, fill));
                let at = format!("dark {dark}, {accent:?}: {rest:.2}, {lit:.2}, {held:.2}");
                println!("{at}");
                // The light theme's own is a tone drawn for it, lighter.
                let drawn = accent == own && !dark;
                assert!(if drawn { lit >= READS } else { lit >= rest.min(READS) && lit + 1e-6 >= rest }, "{at}");
                assert!(held + 1e-6 >= rest, "{at}");
                // At the very end there is nowhere to go.
                let end = [Color::BLACK, Color::WHITE].contains(&accent);
                assert!(end || (lit != rest && held != lit && !near(c.accent_hover, accent) && !near(c.accent_pressed, c.accent_hover)), "{at}");
            }
            let c = Palette::of(&set, dark, of(0x006ECE), 1.0, false).control;
            assert!(near(c.accent_hover, of(0x0065BE)) && near(c.accent_pressed, of(0x005AA9)), "{:?} {:?}", c.accent_hover, c.accent_pressed);
        }
        let c = Palette::of(&set, true, plain(set.palette.accent.dark), 1.0, false).control;
        assert!(near(c.accent_hover, of(0xB2B7FF)) && near(c.accent_pressed, of(0xBABFFF)), "{:?} {:?}", c.accent_hover, c.accent_pressed);
    }

    /// In every accent Settings offers, the factory's, the owner's and the ends
    /// of what may be typed: on a page and its card, and in a popup over what
    /// it reads worst on.
    #[test]
    fn in_nevoa_the_mark_is_seen_on_the_chosen_row_in_any_accent() {
        // The floor and the ceiling of a sheet are of the set built in.
        if lume_tokens::values::VISUAL != "nevoa" {
            return;
        }
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let picked = [
            0x0088FF, 0x3E86BE, 0x009688, 0x4CAF50, 0xFF7043, 0xE53935, 0xE91E63, 0x7E57C2, 0x607D8B, 0x006ECE, 0x0000FF, 0x001040, 0xFFD60A,
            0x808080, 0xFFFFFF, 0x000000_u32,
        ];
        let picked = picked.map(|h| Color::from_rgb8((h >> 16) as u8, (h >> 8) as u8, h as u8));
        let mut least = (f64::MAX, String::new());
        for dark in [false, true] {
            for accent in [plain(set.palette.accent.get(dark))].into_iter().chain(picked) {
                let page = Palette::of(&set, dark, accent, 1.0, true);
                let solid = page.sheet.solid;
                let mut places = vec![(page, solid), (page, over(solid, page.sheet.card_solid, page.sheet.card_solid.a))];
                for opacity in [0.92, 0.86_f32] {
                    let sheet = page.with_popup_material(Some(opacity)).popup_look_of(&set, page.popup_tone()).on_sheet();
                    for behind in [Color::WHITE, Color::BLACK] {
                        let glass = over(behind, sheet.card.bg, sheet.card.bg.a);
                        places.extend([(sheet, glass), (sheet.on_card(), over(glass, sheet.sheet.card, sheet.sheet.card.a))]);
                    }
                }
                for (p, ground) in places {
                    let c = &p.control;
                    for (what, plate) in [("alone", Color::TRANSPARENT), ("chosen", c.row_on), ("pointed", c.row_on_hover), ("pressed", c.row_on_pressed)] {
                        let seen = contrast(p.mark(), over(ground, plate, plate.a));
                        let at = format!("dark {dark} {accent:?} {:?} {what}: {:?} {seen:.2}", p.place, p.mark());
                        assert!(seen >= SEEN, "{at}");
                        if seen < least.0 {
                            least = (seen, at);
                        }
                    }
                }
            }
        }
        println!("MARK the least: {}", least.1);
    }

    #[test]
    fn the_hints_lines_are_the_drawing_s_and_today_s_are_the_pill_s_edge() {
        let set = tokens::now();
        for (dark, drawn) in [(true, [92, 93, 95]), (false, [186, 187, 188])] {
            let p = Palette::of(set, dark, plain(set.palette.accent.get(dark)), 1.0, false);
            if !set.nevoa() {
                assert_eq!(p.hint_line(), p.pill_edge);
                continue;
            }
            let [r, g, b, a] = p.hint_line().into_rgba8();
            assert_eq!(([r, g, b], a), (drawn, 140), "dark {dark}");
        }
    }

    #[test]
    fn two_popups_are_of_glass_only_in_nevoa() {
        for namespace in ["lume_display_identify", "lume_fps_hud"] {
            assert!(is_popup_of(namespace, true) && !is_popup_of(namespace, false), "{namespace}");
        }
        assert!(is_popup_of("lume_control_centre", false) && is_popup_of("lume_control_centre", true));
    }

    fn accent() -> Color {
        Color::from_rgb8(0x3E, 0x86, 0xBE)
    }

    #[test]
    fn the_key_is_read_as_lume_comp_reads_it() {
        let v = |j: &str| serde_json::from_str::<serde_json::Value>(j).unwrap();
        let popup_opacity_of = |s: Option<&serde_json::Value>| popup_opacity(s.and_then(|s| s.get(POPUP_TRANSPARENCY_KEY)), || Some(0.4));
        assert_eq!(popup_opacity_of(None), Some(0.4));
        assert_eq!(popup_opacity_of(Some(&v("{}"))), Some(0.4));
        assert_eq!(popup_opacity(None, || None), None, "an older lume-comp");
        assert_eq!(popup_opacity_of(Some(&v(r#"{"popup_transparency":0}"#))), Some(0.2), "zero is a value, not a missing key");
        assert_eq!(popup_opacity_of(Some(&v(r#"{"popup_transparency":0.335}"#))), Some(0.335));
        assert_eq!(popup_opacity_of(Some(&v(r#"{"popup_transparency":0.05}"#))), Some(0.2));
        assert_eq!(popup_opacity_of(Some(&v(r#"{"popup_transparency":3}"#))), Some(1.0));
        assert_eq!(popup_opacity_of(Some(&v(r#"{"popup_transparency":"x"}"#))), None);
    }

    #[test]
    fn without_the_material_a_popup_looks_as_before() {
        for dark in [false, true] {
            let p = today(dark, accent(), 1.0, true);
            assert_eq!(p.popup_opacity, None);
            assert_eq!(p.popup_look(0.0), p);
            assert_eq!(p.popup_look(1.0), p);
        }
    }

    /// What is drawn outside the card stays a shadow for lume-comp, at the
    /// default (under 0.8 · 0.85 · 0.55 = 0.374; 0.228 at the 0.335 of 21/12)
    /// and at any opacity Settings allows.
    #[test]
    fn nothing_outside_the_card_is_taken_for_card() {
        let taken = 0.8 * 0.85 * POPUP_OPACITY_DEFAULT;
        assert!(popup_shadow_ceiling(POPUP_OPACITY_DEFAULT) < taken);
        assert!(popup_shadow_ceiling(0.335) < 0.228);
        for op in [POPUP_OPACITY_MIN, POPUP_OPACITY_DEFAULT, 0.5, 1.0] {
            for tone in [0.0, 0.5, 1.0] {
                let g = PopupGlass::new(op, tone);
                let ceiling = 0.8 * 0.85 * op;
                assert!(g.wire.a < ceiling, "wire {} at {op}/{tone}", g.wire.a);
                for s in g.contact {
                    assert!(s.color.a < ceiling, "contact {} at {op}/{tone}", s.color.a);
                    assert!(s.offset.y + s.blur_radius <= 7.0, "a contact shadow, short");
                }
            }
        }
        let g = PopupGlass::new(POPUP_OPACITY_DEFAULT, 0.0);
        assert!(g.wire.a < taken && g.contact.iter().all(|s| s.color.a < taken));
        let g = PopupGlass::new(POPUP_OPACITY_DEFAULT, 1.0);
        assert!(g.wire.a < taken && g.contact.iter().all(|s| s.color.a < taken));
        let g = PopupGlass::new(0.335, 1.0);
        assert!(g.wire.a < 0.228 && g.contact.iter().all(|s| s.color.a < 0.228));
    }

    #[test]
    fn the_light_tone_is_black_on_a_246_card() {
        let p = today(false, accent(), 1.0, true).with_popup_material(Some(0.335));
        let look = p.popup_look(0.0);
        let g = look.glass.expect("the material");
        assert!(!look.dark);
        assert_eq!(look.card.bg, Color::from_rgba8(246, 246, 246, 0.335));
        assert_eq!(look.fg, Color { a: 0.86, ..Color::BLACK });
        assert_eq!(look.fg_subtle, Color { a: 0.60, ..Color::BLACK });
        assert_eq!(look.subtle_on_bubble(), look.fg_subtle, "the light tone's as it is");
        assert_eq!(g.bubble.fill[0], atop(Color { a: 0.40, ..Color::WHITE }, LIGHT_VEIL));
        assert_eq!(g.bubble.top, Color { a: 0.85, ..Color::WHITE });
        assert_eq!(look.card.frame.outer, Color { a: 0.08, ..Color::BLACK });
        assert_eq!(look.card.frame.inner, Color { a: 0.34, ..Color::WHITE });
    }

    /// Secondary text on a bubble reads at 4.5:1 on the dark glass at its
    /// brightest (lume-comp's ceiling), wherever it sits on the bubble: its
    /// top, its middle, its bottom (R-F70b M1).
    #[test]
    fn secondary_text_on_a_bubble_reads_over_the_brightest_dark_glass() {
        let g = PopupGlass::new(0.335, 1.0);
        let lin = |v: f32| decode(f64::from(v));
        let srgb = |y: f64| encode(y) as f32;
        let over = |top: Color, under: f32| top.a * top.r + (1.0 - top.a) * under;
        let glass = srgb(GLASS_DARK_Y);
        let text = g.fg_on_bubble;
        for (i, fill) in g.bubble.fill.iter().enumerate() {
            let bubble = over(*fill, glass);
            let ink = over(text, bubble);
            let ratio = (lin(ink) + 0.05) / (lin(bubble) + 0.05);
            assert!(ratio >= 4.5, "fill {i}: {ratio}");
        }
        // The plain secondary text there would not.
        let bubble = over(g.bubble.fill[0], glass);
        let ratio = (lin(over(g.fg_subtle, bubble)) + 0.05) / (lin(bubble) + 0.05);
        assert!(ratio < 4.5, "{ratio}");
    }

    #[test]
    fn the_dark_tone_is_white_on_a_34_card() {
        let p = today(false, accent(), 1.0, true).with_popup_material(Some(0.335));
        let look = p.popup_look(1.0);
        let g = look.glass.expect("the material");
        assert!(look.dark);
        assert_eq!(look.card.bg, Color::from_rgba8(34, 34, 34, 0.335));
        assert_eq!(look.fg, Color { a: 0.92, ..Color::WHITE });
        assert_eq!(look.fg_subtle, Color { a: 0.70, ..Color::WHITE });
        // Stronger on a bubble, which lightens the glass under it.
        assert_eq!(look.subtle_on_bubble(), Color { a: 0.82, ..Color::WHITE });
        assert_eq!(g.bubble.fill[0], Color { a: 0.17, ..Color::WHITE });
        assert_eq!(g.bubble.fill[2], Color { a: 0.09, ..Color::WHITE });
        // The CSS's 0.30 wire is too dark for lume-comp: it stays a shadow.
        assert!(g.wire.a < 0.228);
    }

    #[test]
    fn the_tracks_bottom_light_is_faint() {
        let (l, d) = (PopupGlass::new(0.335, 0.0), PopupGlass::new(0.335, 1.0));
        assert_eq!(l.track.bottom, Color { a: 0.22, ..Color::WHITE });
        assert_eq!(d.track.bottom, Color { a: 0.07, ..Color::WHITE });
        // The rest of the track as it was.
        assert_eq!(l.track.top, Color { a: 0.10, ..Color::BLACK });
        assert_eq!(d.track.top, Color { a: 0.30, ..Color::BLACK });
    }

    #[test]
    fn the_bubbles_and_the_wells_have_the_lens_on_their_edge() {
        let (l, d) = (PopupGlass::new(0.335, 0.0), PopupGlass::new(0.335, 1.0));
        assert_eq!(l.bubble.lens, Some(Lens::raised(0.0)));
        assert_eq!(d.bubble.lens, Some(Lens::raised(1.0)));
        for g in [l, d] {
            assert_eq!((g.disc.lens, g.track.lens, g.fill.lens), (None, None, None), "as they were");
            assert!(g.well.lens.unwrap().sunken && g.segment.lens.unwrap().sunken && !g.pill.lens.unwrap().sunken);
            for r in [g.well, g.segment, g.pill] {
                assert_eq!((r.top.a, r.bottom.a, r.ring.a, r.wire.a), (0.0, 0.0, 0.0, 0.0), "no crescents");
            }
        }
        assert_eq!(l.well.fill[0], atop(Color { a: 0.055, ..Color::BLACK }, LIGHT_VEIL));
        assert_eq!(d.well.fill[0], Color { a: 0.08, ..Color::WHITE });
        assert_eq!(l.segment.fill[1], atop(Color::from_rgba8(120, 120, 128, 0.16), LIGHT_VEIL));
        assert_eq!(d.segment.fill[1], Color::from_rgba8(120, 120, 128, 0.24));
        assert_eq!(l.pill.fill[2], Color { a: 0.94, ..Color::WHITE });
        assert_eq!(d.pill.fill[2], Color { a: 0.20, ..Color::WHITE });
        assert_eq!(l.pill.shadows[0], shadow(0.625, 1.5, black(0.14)));
        // Turning, the lens's tone with it.
        let half = PopupGlass::new(0.335, 0.3);
        assert!(half.bubble.lens.is_some_and(|l| (l.tone - 0.3).abs() < 1e-6 && !l.sunken));
        assert!(half.segment.lens.is_some_and(|l| (l.tone - 0.3).abs() < 1e-6 && l.sunken));
    }

    #[test]
    fn the_accent_as_text_keeps_its_hue_on_either_glass() {
        let hex = |c: Color| {
            let q = |v: f32| (v * 255.0).round() as u8;
            format!("#{:02X}{:02X}{:02X}", q(c.r), q(c.g), q(c.b))
        };
        assert_eq!(hex(accent_text(accent(), true)), "#4F97D0");
        assert_eq!(hex(accent_text(accent(), false)), "#1F6BA1");
        // Lightness to the bound, hue kept; an accent already past it as it is.
        let dark = accent_text(accent(), true);
        assert!((oklab(dark)[0] - f64::from(ACCENT_TEXT_DARK_L)).abs() < 1e-3);
        let (h0, h1) = (oklab(accent()), oklab(dark));
        assert!((h0[2].atan2(h0[1]) - h1[2].atan2(h1[1])).abs() < 0.02);
        let pale = Color::from_rgb8(0x9C, 0xD4, 0xFF);
        assert_eq!(accent_text(pale, true), pale);
        let deep = Color::from_rgb8(0x10, 0x30, 0x60);
        assert_eq!(accent_text(deep, false), deep);
        // Out of gamut at that lightness (a saturated blue): less chroma, in sRGB.
        let blue = accent_text(Color::from_rgb8(0x00, 0x30, 0xFF), true);
        assert!([blue.r, blue.g, blue.b].iter().all(|v| (0.0..=1.0).contains(v)));
        // Lighter than the bound: at it, it read at 2.9:1 only.
        assert!(oklab(blue)[0] > f64::from(ACCENT_TEXT_DARK_L) + 1e-3);
        // Any accent of Settings reads at 3:1 at least on either glass, its hue
        // kept (R-F70 M1: a fixed lightness left pinks, reds and purples at
        // 2.7:1 on the dark one, greens and cyans at 2.9:1 on the light one).
        let contrast = |c: Color, dark: bool| {
            let y = luminance([c.r, c.g, c.b].map(|v| decode(f64::from(v))));
            if dark { (y + 0.05) / (GLASS_DARK_Y + 0.05) } else { (GLASS_LIGHT_Y + 0.05) / (y + 0.05) }
        };
        for hex in [
            0x3E86BE, 0xE040A0, 0xE02020, 0x7030A0, 0x0030FF, 0x20A030, 0x00B8D4, 0xF0C000, 0xFF8000,
            0x8E8E93, 0xFF2D55, 0x5856D6, 0x34C759, 0x00C7BE, 0xFFCC00, 0xAF52DE, 0x000000, 0xFFFFFF,
        ] {
            let c = Color::from_rgb8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
            for dark in [true, false] {
                let t = accent_text(c, dark);
                // The bytes it is drawn with.
                let q = |v: f32| f32::from((v * 255.0).round() as u8) / 255.0;
                let drawn = Color::from_rgb(q(t.r), q(t.g), q(t.b));
                assert!(contrast(drawn, dark) >= ACCENT_TEXT_CONTRAST, "#{hex:06X} dark={dark}: {}", contrast(drawn, dark));
                let (h0, h1) = (oklab(c), oklab(t));
                if h0[1].hypot(h0[2]) > 0.05 && h1[1].hypot(h1[2]) > 0.05 {
                    let turn = (h0[2].atan2(h0[1]) - h1[2].atan2(h1[1])).abs();
                    assert!(turn.min(std::f64::consts::TAU - turn) < 0.05, "#{hex:06X} dark={dark}: hue {turn}");
                }
            }
        }
        // Its alpha kept; the material's at its tone, the palette's on it.
        assert_eq!(accent_text(Color { a: 0.5, ..accent() }, true).a, 0.5);
        let p = today(false, accent(), 1.0, true).with_popup_material(Some(0.335));
        assert_eq!(p.popup_look(1.0).accent_text(), dark);
        assert_eq!(p.popup_look(0.0).accent_text(), accent_text(accent(), false));
        assert_eq!(today(false, accent(), 1.0, true).accent_text(), accent(), "off the material");
    }

    /// The widget's lens unless a topbar popup opts in: then its plates' lens
    /// is the thin line and its card's the softer one, turning or not.
    #[test]
    fn a_topbar_popup_opts_into_its_own_edges() {
        for tone in [0.0f32, 0.3, 1.0] {
            let g = PopupGlass::new(0.335, tone);
            assert_eq!(g.card_edge, Edge::Widget);
            for r in [g.bubble, g.well, g.segment, g.pill] {
                assert_eq!(r.lens.unwrap().edge, Edge::Widget, "{tone}: the default stays");
            }
            let t = g.topbar();
            assert_eq!(t.card_edge, Edge::Soft);
            for (r, was) in [(t.bubble, g.bubble), (t.well, g.well), (t.segment, g.segment), (t.pill, g.pill)] {
                let (l, w) = (r.lens.unwrap(), was.lens.unwrap());
                assert_eq!(l, w.with_edge(Edge::Line), "{tone}: only the edge");
                assert_eq!(Relief { lens: was.lens, ..r }, was);
            }
            assert_eq!((t.disc.lens, t.track.lens, t.fill.lens), (None, None, None));
            assert_eq!(PopupGlass { card_edge: Edge::Widget, ..t }.disc, g.disc);
        }
    }

    /// On the light tone the bubbles, the segmented control and the field
    /// sit on a veil of the card's ink; the dark tone, the discs, the slider
    /// and the card have none.
    #[test]
    fn on_the_light_tone_the_modules_have_a_veil_of_the_cards_ink() {
        assert_eq!(LIGHT_VEIL, Color::from_rgba8(246, 246, 246, 0.17));
        let (l, d) = (PopupGlass::new(0.335, 0.0), PopupGlass::new(0.335, 1.0));
        let w = |a: f32| Color { a, ..Color::WHITE };
        for (i, c) in [w(0.40), w(0.24), w(0.20)].into_iter().enumerate() {
            assert_eq!(l.bubble.fill[i], atop(c, LIGHT_VEIL));
        }
        // White 0.40 over the veil: a little more opaque, a touch darker.
        let top = l.bubble.fill[0];
        assert!((top.a - (0.40 + 0.17 * 0.60)).abs() < 1e-6 && top.r < 1.0 && top.r > 0.99);
        assert_eq!(l.segment.fill, [atop(Color::from_rgba8(120, 120, 128, 0.16), LIGHT_VEIL); 3]);
        assert_eq!(l.well.fill, [atop(Color { a: 0.055, ..Color::BLACK }, LIGHT_VEIL); 3]);
        // Not on the dark tone.
        assert_eq!(d.bubble.fill, [w(0.17), w(0.13), w(0.09)]);
        assert_eq!(d.segment.fill, [Color::from_rgba8(120, 120, 128, 0.24); 3]);
        assert_eq!(d.well.fill, [w(0.08); 3]);
        // Nor on the discs, the slider, the pill or the card.
        assert_eq!(l.disc.fill[0], atop(w(0.30), Color { a: 0.075, ..Color::BLACK }));
        assert_eq!(l.track.fill[0], Color { a: 0.14, ..Color::BLACK });
        assert_eq!(l.fill.fill[0], Color::WHITE);
        assert_eq!(l.pill.fill[0], w(0.94));
        assert_eq!(l.card, Color::from_rgba8(246, 246, 246, 0.335));
        assert_eq!(l.lit_disc(Color::from_rgb8(0x3E, 0x86, 0xBE)).fill[1], Color::from_rgb8(0x3E, 0x86, 0xBE));
        // Halfway through a turn, halfway veiled.
        let half = PopupGlass::new(0.335, 0.5);
        assert!((half.bubble.fill[0].a - (l.bubble.fill[0].a + d.bubble.fill[0].a) / 2.0).abs() < 1e-6);
    }

    /// The answers of a lume-comp of other values, of an older one, of one
    /// that refuses and of none leave a popup without the material: solid in
    /// `nevoa`, whatever Shell transparency and Blur say.
    #[test]
    fn without_the_material_a_popup_of_nevoa_is_solid() {
        let nevoa = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            for shell in [0.5, 0.86, 0.92, 1.0] {
                let p = Palette::of(&nevoa, dark, accent(), shell, true);
                assert_eq!(p.card.bg.a, 1.0, "{shell}");
                assert_eq!(p.popup_look_of(&nevoa, p.popup_tone()).card.bg.a, 1.0, "{shell}");
                let s = PopupSurface::of(&nevoa, dark, shell, true);
                assert_eq!(s.under_material(None).bg.a, 1.0, "{shell}");
                // With it, its glass.
                let look = p.with_popup_material(Some(0.7)).popup_look_of(&nevoa, p.popup_tone());
                assert!((look.card.bg.a - 0.7).abs() < 1e-6 && look.glass.is_some());
                assert!((s.under_material(Some(0.7)).bg.a - 0.7).abs() < 1e-6);
                // What is not a card stays with the shell: the top bar.
                assert_eq!(p.panel.a, shell, "{shell}");
                // Today's, as it was.
                let p = today(dark, accent(), shell, true);
                assert_eq!(p.card.bg.a, popup_alpha(shell, true), "{shell}");
            }
        }
    }

    #[test]
    fn only_what_is_of_the_material_loses_its_glass() {
        for ns in ["lume_control_centre", "lume_dock/part", "lume_launchpad/part", WIDGET_NAMESPACE] {
            assert!(is_solid_namespace(ns), "{ns}");
        }
        for ns in ["lume_launchpad", "lume_dock", "lume_island", "lume_desktop", "lume_bar", "lume_popup_scrim"] {
            assert!(!is_solid_namespace(ns), "{ns}");
        }
    }

    #[test]
    fn a_popup_turns_through_the_tones() {
        let p = today(false, accent(), 1.0, true).with_popup_material(Some(0.335));
        let half = p.popup_look(0.5).glass.unwrap();
        let (l, d) = (PopupGlass::new(0.335, 0.0), PopupGlass::new(0.335, 1.0));
        assert!((half.card.r - (l.card.r + d.card.r) / 2.0).abs() < 1e-6);
        assert_eq!(half.card.a, 0.335);
        assert!(TONE_TURN.as_millis() == 150);
    }

    #[test]
    fn the_popups_are_lume_comps() {
        for ns in [
            "lume_bar",
            "lume_control_centre",
            "lume_wifi_island",
            "lume_bluetooth_island",
            "lume_sound_popover",
            "lume_notification_center",
            "lume_notification_popup",
            "lume_volume_osd",
            "lume_brightness_osd",
            "lume_tray_menu",
            "lume_tray_flyout",
            "lume_tray_quit",
            "lume_app_menu",
            "lume_system_menu",
            "lume_switcher",
            "lume_ws_preview",
            "lume_voice",
            "lume_decorations",
            "lume_clip_toast",
            "lume_launcher_rs",
        ] {
            assert!(is_popup_namespace(ns), "{ns}");
        }
        for ns in ["lume_island", "lume_island_banner", "lume_dock", "lume_overview", "x_menu", WIDGET_NAMESPACE] {
            assert!(!is_popup_namespace(ns), "{ns}");
        }
        assert!(is_tinted_namespace(WIDGET_NAMESPACE) && is_tinted_namespace("lume_bar"));
        assert!(!is_tinted_namespace("lume_dock") && !is_tinted_namespace("lume_desktop"));
    }

    #[test]
    fn app_menus_keep_their_shadow_under_the_material() {
        let s = PopupSurface::new(false, 1.0, true).under_material(Some(0.335));
        assert!(s.shadow.a < 0.228);
        let s = PopupSurface::new(true, 1.0, true).under_material(None);
        assert_eq!(s.shadow.a, 0.34);
        assert_eq!(s, PopupSurface::new(true, 1.0, true), "without the material, as before");
    }

    /// m2 of R-F70: the card of an app's menu is the one lume-comp works its
    /// glass out for, the material's gray as opaque as Popup transparency,
    /// whatever the shell opacity.
    #[test]
    fn app_menus_draw_the_card_lume_comp_counts_on() {
        for shell in [0.5, 0.8, 1.0] {
            let light = PopupSurface::new(false, shell, true).under_material(Some(0.335));
            assert_eq!(light.bg, Color::from_rgba(246.0 / 255.0, 246.0 / 255.0, 246.0 / 255.0, 0.335));
            let dark = PopupSurface::new(true, shell, true).under_material(Some(0.335));
            assert_eq!(dark.bg, Color::from_rgba(34.0 / 255.0, 34.0 / 255.0, 34.0 / 255.0, 0.335));
        }
    }

    /// White stays on every factory swatch and on the obsidian coral; a light
    /// accent takes the dark text, which reads. The palettes' fg_on_accent is
    /// not this rule: it stays white, whatever the accent (it is written on
    /// the danger red and on dark toolbars too).
    #[test]
    fn what_is_written_on_the_accent_reads_and_white_stays_where_it_did() {
        let hex = |h: u32| Color::from_rgb8((h >> 16) as u8, (h >> 8) as u8, h as u8);
        let factory = [0x0088FF, 0x3E86BE, 0x009688, 0x4CAF50, 0xFF7043, 0xE53935, 0xE91E63, 0x7E57C2, 0x607D8B];
        for h in factory.into_iter().chain([0xFF6B63, 0x077EE4, 0x4A2C82, 0x000000]) {
            assert_eq!(on_accent(hex(h)), Color::WHITE, "#{h:06X}");
        }
        for h in [0xFFD60A, 0xFFEB3B, 0x5AC8FA, 0xFFFFFF] {
            let ink = on_accent(hex(h));
            assert_eq!(ink, LIGHT_FG, "#{h:06X}");
            assert!(contrast(ink, hex(h)) >= ON_ACCENT_CONTRAST, "#{h:06X}");
        }
        assert!((contrast(Color::WHITE, Color::BLACK) - 21.0).abs() < 1e-3);
        assert!((contrast(Color::WHITE, hex(0xFF7043)) - 2.74).abs() < 0.01);
        for dark in [false, true] {
            for h in [0xFFD60A, 0x077EE4, 0xFFFFFF] {
                assert_eq!(Palette::new(dark, hex(h), 1.0).fg_on_accent, Color::WHITE, "#{h:06X}");
            }
        }
    }
}
