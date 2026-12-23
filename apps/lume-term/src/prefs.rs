// SPDX-License-Identifier: GPL-3.0-only
//! LumeOS Terminal Preferences (`Ctrl+,`): sober LumeOS sheet with Appearance,
//! Behaviour, and Shortcuts pages, mini-terminal palette cards, chrome mode,
//! opacity/padding sliders, cursor style, font settings, and custom palette
//! editor. COSMIC Terminal settings save immediately to `com.system76.CosmicTerm`;
//! LumeOS-specific preferences persist atomically to `~/.config/lumeos/term.json`.

use std::borrow::Cow;
use std::sync::Mutex;

use alacritty_terminal::vte::ansi::Handler as _;
use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{self, Alignment, Background, Border, Color, Length, Shadow, Vector};
use cosmic::widget;
use cosmic_term::Terminal;
use cosmic_term::config::{AppTheme, ColorSchemeId, ColorSchemeKind};
use cosmic_term::shortcuts::{self, KeyBindAction};

use crate::lume::{self, ChromeMode, CursorKind};
use crate::palettes::{self, Origin, Palette};
use crate::{App, Message};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Appearance,
    Behaviour,
    Shortcuts,
}

#[derive(Clone, Debug)]
pub enum PrefsMsg {
    Page(Page),
    Close,
    CloseHover(bool),
    Nop,
    AppTheme(AppTheme),
    Palette(String),
    ChromeMode(ChromeMode),
    Opacity(u8),
    Padding(u16),
    ShowStatusBar(bool),
    CursorStyle(CursorKind),
    SaveLume,
    Font(usize),
    /// The list of fonts opens, or closes.
    Fonts(bool),
    FontSize(u16),
    BrightBold(bool),
    InheritDir(bool),
    ShowAllPalettes(bool),
    /// A new palette, starting from the current one.
    NewPalette,
    /// Edit the custom palette of this name.
    EditPalette(String),
    DraftName(String),
    DraftColor(usize, String),
    DraftSave,
    DraftDelete,
    DraftCancel,
}

/// A palette being made or edited.
#[derive(Clone, Debug)]
pub struct Draft {
    /// The custom palette it edits; None for a new one.
    pub id: Option<ColorSchemeId>,
    pub kind: ColorSchemeKind,
    pub name: String,
    pub hex: [String; 19],
}

/// The shortcuts lume-term acts on, as the Shortcuts page lists them.
pub(crate) const SHORTCUT_GROUPS: &[(&str, &[KeyBindAction])] = &[
    ("Tabs", &[KeyBindAction::TabNew, KeyBindAction::TabClose, KeyBindAction::TabNext, KeyBindAction::TabPrev]),
    (
        "Split Panes",
        &[
            KeyBindAction::PaneSplitVertical,
            KeyBindAction::PaneSplitHorizontal,
            KeyBindAction::PaneFocusLeft,
            KeyBindAction::PaneFocusRight,
            KeyBindAction::PaneFocusUp,
            KeyBindAction::PaneFocusDown,
            KeyBindAction::PaneToggleMaximized,
        ],
    ),
    (
        "Clipboard",
        &[KeyBindAction::Copy, KeyBindAction::CopyOrSigint, KeyBindAction::Paste, KeyBindAction::SelectAll],
    ),
    ("Find", &[KeyBindAction::Find]),
    ("Zoom", &[KeyBindAction::ZoomIn, KeyBindAction::ZoomOut, KeyBindAction::ZoomReset]),
    ("Window", &[KeyBindAction::Settings, KeyBindAction::WindowClose]),
];

/// What the status bar shows (`App::status_words`).
pub(crate) const STATUS_BAR_SHOWS: &str = "Directory, pane count, font, and grid size";

/// Opening and closing times (ms) of the dialog.
const OPEN_MS: u64 = 220;
const CLOSE_MS: u64 = 120;

/// Monospace families with at least one regular-weight face, sorted.
pub fn monospace_families() -> Vec<String> {
    let fs = iced::advanced::graphics::text::font_system();
    let guard = fs.read().unwrap();
    let mut names: Vec<String> = guard
        .db()
        .faces()
        .filter(|f| f.monospaced && f.weight.0 % 100 == 0)
        .filter_map(|f| f.families.first().map(|(n, _)| n.clone()))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// Sets one field of the config and saves it (the CosmicConfigEntry setters).
macro_rules! save {
    ($app:expr, $name:ident, $value:expr) => {{
        let value = $value;
        match &$app.config_handler {
            Some(handler) => {
                if let Err(err) = paste::paste! { $app.config.[<set_ $name>](handler, value) } {
                    log::warn!("failed to save {}: {err}", stringify!($name));
                }
            }
            None => $app.config.$name = value,
        }
    }};
}

fn ensure_monospace_families(cache: &mut Vec<String>, load: impl FnOnce() -> Vec<String>) {
    if cache.is_empty() {
        *cache = load();
    }
}

impl App {
    pub(crate) fn prefs_open(&mut self, page: Page) -> Task<Message> {
        ensure_monospace_families(&mut self.font_names, monospace_families);
        if self.prefs.is_none() || self.prefs_anim.is_some_and(|a| !a.opening()) {
            self.prefs_anim = Some(lume_ui::Anim::open(OPEN_MS));
        }
        self.prefs = Some(page);
        self.prefs_close_hover = false;
        Task::none()
    }

    pub(crate) fn prefs_update(&mut self, msg: PrefsMsg) -> Task<Message> {
        match msg {
            PrefsMsg::Page(page) => {
                self.prefs = Some(page);
                self.fonts_open = false;
            }
            PrefsMsg::Close => {
                self.fonts_open = false;
                self.prefs_close_hover = false;
                self.lume.save();
                if self.prefs.is_some() && !self.prefs_anim.is_some_and(|a| !a.opening()) {
                    self.prefs_anim = Some(lume_ui::Anim::close(CLOSE_MS));
                }
                return self.focus_terminal();
            }
            PrefsMsg::CloseHover(h) => self.prefs_close_hover = h,
            PrefsMsg::Nop => {}
            PrefsMsg::AppTheme(theme) => {
                save!(self, app_theme, theme);
                return Task::batch([cosmic::command::set_theme(self.config.app_theme.theme()), self.config_applied()]);
            }
            PrefsMsg::Palette(name) => {
                match self.color_scheme_kind() {
                    ColorSchemeKind::Dark => save!(self, syntax_theme_dark, name),
                    ColorSchemeKind::Light => save!(self, syntax_theme_light, name),
                }
                return self.config_applied();
            }
            PrefsMsg::ChromeMode(mode) => {
                self.lume.chrome_mode = mode;
                self.lume.save();
            }
            PrefsMsg::Opacity(_opacity) => {
                // Temporarily locked at 100% while blur & transparency are disabled.
                self.lume.opacity = lume::MAX_OPACITY;
            }
            PrefsMsg::Padding(padding) => {
                self.lume.padding = padding.clamp(lume::MIN_PADDING, lume::MAX_PADDING);
            }
            PrefsMsg::ShowStatusBar(show) => {
                self.lume.show_status_bar = show;
                self.lume.save();
            }
            PrefsMsg::CursorStyle(kind) => {
                self.lume.cursor_style = kind;
                self.lume.save();
                self.apply_cursor_style();
            }
            PrefsMsg::SaveLume => {
                self.lume.save();
            }
            PrefsMsg::Fonts(open) => self.fonts_open = open,
            PrefsMsg::Font(i) => {
                self.fonts_open = false;
                if let Some(name) = self.font_names.get(i).cloned() {
                    save!(self, font_name, name);
                    return self.config_applied();
                }
            }
            PrefsMsg::FontSize(size) => {
                save!(self, font_size, size.clamp(6, 40));
                return self.config_applied();
            }
            PrefsMsg::BrightBold(v) => {
                save!(self, use_bright_bold, v);
                return self.config_applied();
            }
            PrefsMsg::InheritDir(v) => save!(self, tab_new_inherit_working_directory, v),
            PrefsMsg::ShowAllPalettes(v) => self.show_all_palettes = v,
            PrefsMsg::NewPalette => {
                let kind = self.color_scheme_kind();
                let current = self.config.syntax_theme(kind, None).0;
                if let Some(p) = self.palettes.iter().find(|p| p.kind == kind && p.name == current) {
                    self.draft =
                        Some(Draft { id: None, kind, name: format!("{} Custom", p.name), hex: palettes::to_hex(&p.scheme) });
                }
            }
            PrefsMsg::EditPalette(name) => {
                let kind = self.color_scheme_kind();
                if let Some(p) = self.palettes.iter().find(|p| p.kind == kind && p.name == name)
                    && let Origin::Custom(id) = p.origin
                {
                    self.draft = Some(Draft { id: Some(id), kind, name: p.name.clone(), hex: palettes::to_hex(&p.scheme) });
                }
            }
            PrefsMsg::DraftName(name) => {
                if let Some(d) = self.draft.as_mut() {
                    d.name = name;
                }
            }
            PrefsMsg::DraftColor(i, v) => {
                if let Some(d) = self.draft.as_mut()
                    && i < d.hex.len()
                {
                    d.hex[i] = v;
                }
            }
            PrefsMsg::DraftCancel => self.draft = None,
            PrefsMsg::DraftSave => {
                let Some(d) = self.draft.clone() else { return Task::none() };
                let name = match d.name.trim() {
                    "" => "Custom Palette".to_string(),
                    n => n.to_string(),
                };
                let Some(scheme) = palettes::from_hex(&name, &d.hex) else { return Task::none() };
                let mut map = self.config.color_schemes(d.kind).clone();
                let id = d.id.unwrap_or_else(|| ColorSchemeId(map.keys().map(|k| k.0 + 1).max().unwrap_or(0)));
                map.insert(id, scheme);
                match d.kind {
                    ColorSchemeKind::Dark => {
                        save!(self, color_schemes_dark, map);
                        save!(self, syntax_theme_dark, name);
                    }
                    ColorSchemeKind::Light => {
                        save!(self, color_schemes_light, map);
                        save!(self, syntax_theme_light, name);
                    }
                }
                self.draft = None;
                return self.config_applied();
            }
            PrefsMsg::DraftDelete => {
                let Some(d) = self.draft.take() else { return Task::none() };
                let Some(id) = d.id else { return Task::none() };
                let mut map = self.config.color_schemes(d.kind).clone();
                let removed = map.remove(&id).map(|s| s.name);
                let in_use = removed.is_some_and(|n| n == self.config.syntax_theme(d.kind, None).0);
                match d.kind {
                    ColorSchemeKind::Dark => {
                        save!(self, color_schemes_dark, map);
                        if in_use {
                            save!(self, syntax_theme_dark, palettes::LUME_DARK.to_string());
                        }
                    }
                    ColorSchemeKind::Light => {
                        save!(self, color_schemes_light, map);
                        if in_use {
                            save!(self, syntax_theme_light, palettes::LUME_LIGHT.to_string());
                        }
                    }
                }
                return self.config_applied();
            }
        }
        Task::none()
    }

    /// Updates `term_config.default_cursor_style` and applies it live to every
    /// open terminal instance.
    pub(crate) fn apply_cursor_style(&mut self) {
        self.term_config.default_cursor_style = self.lume.cursor_style.to_alacritty();
        for (_, tabs) in self.pane_model.panes.iter() {
            for entity in tabs.iter() {
                if let Some(t) = tabs.data::<Mutex<Terminal>>(entity) {
                    let mut terminal = t.lock().unwrap();
                    {
                        let mut term = terminal.term.lock();
                        term.set_options(self.term_config.clone());
                        term.set_cursor_style(None);
                    }
                    terminal.needs_update = true;
                }
            }
        }
    }

    /// Called on every animation frame: a finished close drops the dialog.
    pub(crate) fn prefs_frame(&mut self) {
        if let Some(anim) = self.prefs_anim
            && !anim.running()
        {
            if !anim.opening() {
                self.prefs = None;
            }
            self.prefs_anim = None;
        }
    }

    /// Pushes the config to the open terminals and the font system.
    pub(crate) fn config_applied(&mut self) -> Task<Message> {
        crate::set_monospace_family(&self.config.font_name);
        self.term_font = crate::term_font(&self.config.font_name);
        self.palettes = palettes::all(&self.config);
        self.themes = palettes::themes(&self.palettes);
        self.key_binds = crate::key_binds(&self.config);
        if crate::nevoa::on() {
            self.paint_selection();
        }
        let kind = self.color_scheme_kind();
        for (_, tabs) in self.pane_model.panes.iter() {
            for entity in tabs.iter() {
                if let Some(t) = tabs.data::<Mutex<Terminal>>(entity) {
                    t.lock().unwrap().set_config(&self.config, kind, &self.themes);
                }
            }
        }
        Task::none()
    }

    pub(crate) fn prefs_view(&self, page: Page) -> Element<'_, Message> {
        let p = self.prefs_anim.map(|a| a.value()).unwrap_or(1.0);
        let chrome = self.chrome();
        let go = |page| Message::Prefs(PrefsMsg::Page(page));

        let close_btn = {
            let hovered = self.prefs_close_hover;
            let fill = Color::from_rgb8(0xF4, 0x72, 0x6A);
            let rim = Color { a: lume_ui::tokens::lights::EDGE, ..Color::BLACK };
            let glyph: Element<'_, Message> = if hovered {
                lume_ui::symbol::symbol(
                    lume_ui::symbol::sym::XMARK,
                    lume_ui::tokens::lights::GLYPH,
                    // Bold, as `lume_ui::lights`' own glyphs.
                    lume_ui::text::Style::Headline.emphasized_weight(),
                )
                .class(cosmic::style::Text::Color(Color::from_rgb8(0x4A, 0x12, 0x10)))
                .into()
            } else {
                widget::Space::new().into()
            };
            let dot = widget::container(glyph).center(lume_ui::tokens::lights::SIZE).class(
                cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border {
                        radius: (lume_ui::tokens::lights::SIZE / 2.0).into(),
                        width: lume_ui::tokens::lights::EDGE_W,
                        color: rim,
                    },
                    ..Default::default()
                })),
            );
            widget::mouse_area(widget::container(dot).center(24))
                .interaction(iced::mouse::Interaction::Pointer)
                .on_enter(Message::Prefs(PrefsMsg::CloseHover(true)))
                .on_exit(Message::Prefs(PrefsMsg::CloseHover(false)))
                .on_press(Message::Prefs(PrefsMsg::Close))
        };

        let top = widget::container(
            widget::row::with_children(vec![
                widget::Space::new().width(24).into(),
                widget::container(lume_ui::view_switcher(vec![
                    ("preferences-desktop-appearance-symbolic", "Appearance", page == Page::Appearance, go(Page::Appearance)),
                    ("preferences-system-symbolic", "Behaviour", page == Page::Behaviour, go(Page::Behaviour)),
                    (
                        "preferences-desktop-keyboard-shortcuts-symbolic",
                        "Shortcuts",
                        page == Page::Shortcuts,
                        go(Page::Shortcuts),
                    ),
                ]))
                .center_x(Length::Fill)
                .into(),
                close_btn.into(),
            ])
            .align_y(Alignment::Center),
        )
        .padding([10, 14])
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            border: Border { width: 0.0, ..Default::default() },
            shadow: Shadow { color: chrome.div, offset: Vector::new(0.0, 1.0), blur_radius: 0.0 },
            ..Default::default()
        })));

        let body = match page {
            Page::Appearance => self.appearance_page(),
            Page::Behaviour => self.behaviour_page(),
            Page::Shortcuts => self.shortcuts_page(),
        };

        let card = widget::container(
            widget::column::with_children(vec![
                top.into(),
                widget::container(
                    widget::scrollable(widget::container(body).padding([18, 26, 26, 28]).width(Length::Fill))
                        .direction(lume_ui::thin_scrollbar())
                        .class(cosmic::style::iced::Scrollable::Minimal)
                        .height(Length::Fill),
                )
                .padding([0, 0, 4, 0])
                .into(),
            ]),
        )
        .width(Length::Fill)
        .max_width(680.0)
        .height(Length::Fill)
        .max_height(760.0)
        .class(cosmic::style::Container::Custom(Box::new(move |theme| {
            let cosmic = theme.cosmic();
            let mut edge: Color = cosmic.on_bg_color().into();
            edge.a = if cosmic.is_dark { 0.12 } else { 0.11 };
            iced::widget::container::Style {
                background: Some(Background::Color(cosmic.bg_color().into())),
                text_color: Some(cosmic.on_bg_color().into()),
                icon_color: Some(cosmic.on_bg_color().into()),
                border: Border { radius: lume_ui::tokens::RADIUS_DIALOG.into(), width: 1.0, color: edge },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if cosmic.is_dark { 0.52 } else { 0.24 }),
                    offset: Vector::new(0.0, 12.0),
                    blur_radius: 40.0,
                },
                ..Default::default()
            }
        })));
        let card = widget::mouse_area(card).on_press(Message::Prefs(PrefsMsg::Nop));
        let card = lume_ui::appear(card, p, 8.0, 0.96);
        widget::mouse_area(
            widget::container(card)
                .padding(22)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.34 * p))),
                    ..Default::default()
                }))),
        )
        .on_press(Message::Prefs(PrefsMsg::Close))
        .into()
    }

    /// The palettes of `kind` to choose from: LumeOS' curated ones first, then
    /// custom, COSMIC's, Ptyxis' primary ones, and the bundled on demand.
    pub(crate) fn shown_palettes(&self, kind: ColorSchemeKind, current: &str) -> Vec<&Palette> {
        let rank = |p: &Palette| match p.origin {
            Origin::Lume => 0,
            Origin::Custom(_) => 1,
            Origin::Cosmic => 2,
            Origin::Primary => 3,
            Origin::Bundled => 4,
        };
        let mut shown: Vec<&Palette> = self
            .palettes
            .iter()
            .filter(|p| p.kind == kind && (self.show_all_palettes || p.origin != Origin::Bundled || p.name == current))
            .collect();
        shown.sort_by(|a, b| {
            rank(a).cmp(&rank(b)).then_with(|| {
                if a.origin == Origin::Lume && b.origin == Origin::Lume {
                    std::cmp::Ordering::Equal
                } else {
                    a.name.to_lowercase().cmp(&b.name.to_lowercase())
                }
            })
        });
        shown
    }

    fn appearance_page(&self) -> Element<'_, Message> {
        if let Some(draft) = &self.draft {
            return self.palette_editor(draft);
        }
        let kind = self.color_scheme_kind();
        let current = self.config.syntax_theme(kind, None).0;
        let palette_look = self.look;
        let accent = palette_look.accent;

        let mut cells: Vec<Element<'_, Message>> = self
            .shown_palettes(kind, &current)
            .into_iter()
            .map(|p| self.palette_card(p, p.name == current, accent))
            .collect();
        cells.push(new_palette_card());

        let bundled = self.palettes.iter().filter(|p| p.kind == kind && p.origin == Origin::Bundled).count();
        let app_theme = self.config.app_theme;
        let theme_row = lume_ui::list(vec![
            lume_ui::row(
                "Appearance Mode",
                Some("Follow LumeOS theme or lock Light / Dark"),
                lume_ui::segmented(vec![
                    ("System", app_theme == AppTheme::System, Message::Prefs(PrefsMsg::AppTheme(AppTheme::System))),
                    ("Light", app_theme == AppTheme::Light, Message::Prefs(PrefsMsg::AppTheme(AppTheme::Light))),
                    ("Dark", app_theme == AppTheme::Dark, Message::Prefs(PrefsMsg::AppTheme(AppTheme::Dark))),
                ]),
            ),
            lume_switch_row(
                "Show All Palettes",
                Some(Cow::Owned(format!("{bundled} additional palettes from Gogh / Ptyxis"))),
                self.show_all_palettes,
                |v| Message::Prefs(PrefsMsg::ShowAllPalettes(v)),
                palette_look,
            ),
        ]);

        let palettes_section = widget::column::with_children(vec![
            in_threes(cells),
            theme_row,
        ])
        .spacing(14);

        // Chrome & Surface layout controls (matching docs/term-lume.html)
        let chrome_mode = self.lume.chrome_mode;
        let _opacity = self.lume.opacity;
        let padding = self.lume.padding;
        let chrome_list = lume_ui::list(vec![
            lume_ui::row(
                "Chrome Style",
                Some("Pill tabs, compact minimal header, or floating session sidebar"),
                lume_ui::segmented(
                    ChromeMode::ALL
                        .iter()
                        .copied()
                        .map(|m| (m.label(), chrome_mode == m, Message::Prefs(PrefsMsg::ChromeMode(m))))
                        .collect(),
                ),
            ),
            lume_ui::row(
                "Background Opacity",
                Some("Temporarily disabled while blur & transparency are being reworked"),
                widget::row::with_children(vec![
                    widget::container(
                        lume_ui::shell::slider::tahoe::slider(
                            f32::from(lume::MIN_OPACITY)..=f32::from(lume::MAX_OPACITY),
                            f32::from(lume::MAX_OPACITY),
                            |_| Message::Prefs(PrefsMsg::Opacity(lume::MAX_OPACITY)),
                            palette_look,
                        )
                        .step(1.0)
                        .disabled(),
                    )
                    .width(Length::Fixed(148.0))
                    .into(),
                    widget::container(
                        lume_ui::text::mono(format!("{}%", lume::MAX_OPACITY), lume_ui::text::Style::Callout)
                            .class(cosmic::style::Text::Custom(lume_ui::dim)),
                    )
                    .width(Length::Fixed(42.0))
                    .align_x(Alignment::End)
                    .into(),
                ])
                .spacing(10)
                .align_y(Alignment::Center),
            ),
            lume_ui::row(
                "Inner Padding",
                Some("Breathing room around terminal content"),
                widget::row::with_children(vec![
                    widget::container(
                        lume_ui::shell::slider::tahoe::slider(
                            f32::from(lume::MIN_PADDING)..=f32::from(lume::MAX_PADDING),
                            f32::from(padding),
                            |v| Message::Prefs(PrefsMsg::Padding(v.round() as u16)),
                            palette_look,
                        )
                        .step(1.0)
                        .on_release(Message::Prefs(PrefsMsg::SaveLume)),
                    )
                    .width(Length::Fixed(148.0))
                    .into(),
                    widget::container(
                        lume_ui::text::mono(format!("{padding}px"), lume_ui::text::Style::Callout)
                            .class(cosmic::style::Text::Custom(lume_ui::dim)),
                    )
                    .width(Length::Fixed(42.0))
                    .align_x(Alignment::End)
                    .into(),
                ])
                .spacing(10)
                .align_y(Alignment::Center),
            ),
            lume_switch_row(
                "Bottom Status Bar",
                Some(Cow::Borrowed(STATUS_BAR_SHOWS)),
                self.lume.show_status_bar,
                |v| Message::Prefs(PrefsMsg::ShowStatusBar(v)),
                palette_look,
            ),
        ]);

        // Typography & Cursor
        let font_index = self.font_names.iter().position(|n| *n == self.config.font_name);
        let size = self.config.font_size;
        let cursor_style = self.lume.cursor_style;
        let typography = lume_ui::list(vec![
            lume_ui::row(
                "Font Family",
                None,
                widget::dropdown(&self.font_names, font_index, |i| Message::Prefs(PrefsMsg::Font(i))),
            ),
            lume_ui::row(
                "Font Size",
                None,
                lume_ui::spin(
                    format!("{size} pt"),
                    (size > 6).then(|| Message::Prefs(PrefsMsg::FontSize(size - 1))),
                    (size < 40).then(|| Message::Prefs(PrefsMsg::FontSize(size + 1))),
                ),
            ),
            lume_ui::row(
                "Cursor Style",
                Some("Applied live to alacritty with smooth animation"),
                lume_ui::segmented(
                    CursorKind::ALL
                        .iter()
                        .copied()
                        .map(|c| (c.label(), cursor_style == c, Message::Prefs(PrefsMsg::CursorStyle(c))))
                        .collect(),
                ),
            ),
        ]);

        widget::column::with_children(vec![
            lume_ui::group("Color Palette", palettes_section),
            lume_ui::group("Window & Chrome", chrome_list),
            lume_ui::group("Typography & Cursor", typography),
        ])
        .spacing(24)
        .into()
    }

    fn behaviour_page(&self) -> Element<'_, Message> {
        let palette_look = self.look;
        let tabs = lume_ui::list(vec![lume_switch_row(
            "New Tabs Use Current Directory",
            Some(Cow::Borrowed("Open new tabs and split panes in the active working directory")),
            self.config.tab_new_inherit_working_directory,
            |v| Message::Prefs(PrefsMsg::InheritDir(v)),
            palette_look,
        )]);
        let text = lume_ui::list(vec![lume_switch_row(
            "Bright Bold Text",
            Some(Cow::Borrowed("Render bold text using the bright ANSI palette colors")),
            self.config.use_bright_bold,
            |v| Message::Prefs(PrefsMsg::BrightBold(v)),
            palette_look,
        )]);
        widget::column::with_children(vec![lume_ui::group("Sessions", tabs), lume_ui::group("Rendering", text)])
            .spacing(24)
            .into()
    }

    /// LumeOS palette card (`docs/term-lume.html` `.pal-card`): mini-terminal
    /// preview (`~/lume ❯ ls` / `lume-term  lume-bar`), subtle ANSI color dots,
    /// and palette name below; accented border and soft tint when selected.
    fn palette_card<'a>(&'a self, p: &'a Palette, selected: bool, accent: Color) -> Element<'a, Message> {
        let mut foot: Vec<Element<'a, Message>> = vec![
            lume_ui::text::emphasized(p.name.as_str(), lume_ui::text::Style::Callout)
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .width(Length::Fill)
                .into(),
        ];
        if matches!(p.origin, Origin::Custom(_)) {
            foot.push(
                widget::button::custom(widget::icon::from_name("document-edit-symbolic").size(13))
                    .padding(3)
                    .class(lume_ui::flat_class(0.0, 6.0))
                    .on_press(Message::Prefs(PrefsMsg::EditPalette(p.name.clone())))
                    .into(),
            );
        }
        let card = sample_card(
            &p.scheme,
            selected,
            accent,
            self.term_font,
            widget::row::with_children(foot).spacing(4).align_y(Alignment::Center).into(),
        );
        widget::mouse_area(card)
            .interaction(iced::mouse::Interaction::Pointer)
            .on_press(Message::Prefs(PrefsMsg::Palette(p.name.clone())))
            .into()
    }

    /// The palette editor: name, window colors, and 16 ANSI colors as hex fields
    /// with swatches and a live mini-terminal preview card on top.
    fn palette_editor<'a>(&'a self, d: &'a Draft) -> Element<'a, Message> {
        let accent = self.look.accent;
        let back = widget::button::custom(widget::icon::from_name("go-previous-symbolic").size(16))
            .width(30)
            .height(30)
            .padding(7)
            .class(lume_ui::flat_class(0.0, 15.0))
            .on_press(Message::Prefs(PrefsMsg::DraftCancel));
        let title = lume_ui::text::headline(if d.id.is_some() { "Edit Palette" } else { "New Palette" });
        let top = widget::row::with_children(vec![back.into(), title.into()]).spacing(10).align_y(Alignment::Center);

        let valid = palettes::from_hex(&d.name, &d.hex);
        let preview: Element<'a, Message> = match &valid {
            Some(scheme) => sample_card(
                scheme,
                true,
                accent,
                self.term_font,
                lume_ui::text::emphasized(
                    if d.name.trim().is_empty() { "Custom Palette".to_string() } else { d.name.clone() },
                    lume_ui::text::Style::Callout,
                )
                .into(),
            ),
            None => lume_ui::text::body("Some colors are not valid (#RRGGBB).")
                .class(cosmic::style::Text::Custom(lume_ui::dim))
                .into(),
        };

        let color_row = |i: usize| -> Element<'a, Message> {
            let swatch = palettes::parse_hex(&d.hex[i]);
            let ok = swatch.is_some() || d.hex[i].trim().is_empty();
            let color = swatch.map(|c| Color::from_rgb8(c.r, c.g, c.b));
            let chip = widget::container(widget::Space::new()).width(22).height(22).class(
                cosmic::style::Container::Custom(Box::new(move |theme| {
                    let on: Color = theme.cosmic().on_bg_color().into();
                    iced::widget::container::Style {
                        background: color.map(Background::Color),
                        border: Border {
                            radius: 6.0.into(),
                            width: 1.0,
                            color: if ok { Color { a: 0.15, ..on } } else { Color::from_rgb(0.88, 0.2, 0.2) },
                        },
                        ..Default::default()
                    }
                })),
            );
            let input = widget::text_input("#RRGGBB", d.hex[i].as_str())
                .on_input(move |v| Message::Prefs(PrefsMsg::DraftColor(i, v)))
                .width(Length::Fixed(110.0));
            lume_ui::row(
                palettes::FIELDS[i],
                None,
                widget::row::with_children(vec![chip.into(), input.into()]).spacing(10).align_y(Alignment::Center),
            )
        };

        let name = lume_ui::list(vec![lume_ui::row(
            "Name",
            None,
            widget::text_input("Custom Palette", d.name.as_str())
                .on_input(|v| Message::Prefs(PrefsMsg::DraftName(v)))
                .width(Length::Fixed(240.0)),
        )]);
        let window = lume_ui::list((0..3).map(color_row).collect());
        let normal = lume_ui::list((3..11).map(color_row).collect());
        let bright = lume_ui::list((11..19).map(color_row).collect());

        let text_button = |label: &'static str, rest: f32, msg: Option<Message>| -> Element<'a, Message> {
            widget::button::custom(lume_ui::text::body(label))
                .padding([7, 18])
                .class(lume_ui::flat_class(rest, 9.0))
                .on_press_maybe(msg)
                .into()
        };
        let mut actions: Vec<Element<'a, Message>> = Vec::new();
        if d.id.is_some() {
            actions.push(text_button("Delete", 0.06, Some(Message::Prefs(PrefsMsg::DraftDelete))));
        }
        actions.push(widget::Space::new().width(Length::Fill).into());
        actions.push(text_button("Cancel", 0.06, Some(Message::Prefs(PrefsMsg::DraftCancel))));
        actions.push(text_button("Save", 0.14, valid.is_some().then_some(Message::Prefs(PrefsMsg::DraftSave))));

        widget::column::with_children(vec![
            top.into(),
            widget::container(preview).max_width(240.0).into(),
            lume_ui::group("Palette", name),
            lume_ui::group("Window", window),
            lume_ui::group("Colors", normal),
            lume_ui::group("Bright Colors", bright),
            widget::row::with_children(actions).spacing(10).align_y(Alignment::Center).into(),
        ])
        .spacing(22)
        .into()
    }

    fn shortcuts_page(&self) -> Element<'_, Message> {
        let config = shortcuts::ShortcutsConfig::new(self.config.shortcuts_custom.clone());
        let groups: Vec<Element<'_, Message>> = SHORTCUT_GROUPS
            .iter()
            .map(|(title, actions)| {
                let rows = actions
                    .iter()
                    .copied()
                    .map(|action| {
                        let keys = keys(&config, action).join(", ");
                        let keys = if keys.is_empty() { "Disabled".to_string() } else { keys };
                        lume_ui::row(
                            shortcuts::action_label(action),
                            None,
                            lume_ui::text::mono(keys, lume_ui::text::Style::Callout)
                                .class(cosmic::style::Text::Custom(lume_ui::dim)),
                        )
                    })
                    .collect();
                lume_ui::group(title, lume_ui::list(rows))
            })
            .collect();
        widget::column::with_children(groups).spacing(24).into()
    }
}

/// Action row with a LumeOS Tahoe toggle switch (`lume_ui::shell::switch`).
fn lume_switch_row<'a>(
    title: &'a str,
    subtitle: Option<Cow<'a, str>>,
    value: bool,
    on_toggle: impl Fn(bool) -> Message + Clone + 'static,
    palette: lume_ui::palette::Palette,
) -> Element<'a, Message> {
    let mut text = widget::column::with_capacity(2).push(lume_ui::text::body(title));
    if let Some(sub) = subtitle {
        text = text.push(lume_ui::text::subheadline(sub).class(cosmic::style::Text::Custom(lume_ui::dim)));
    }
    let flip = on_toggle(!value);
    let sw = lume_ui::shell::switch::switch(value, on_toggle, palette);
    let body = widget::container(
        widget::row::with_children(vec![text.width(Length::Fill).into(), sw.into()])
            .spacing(lume_ui::tokens::list::ROW_SPACING)
            .align_y(Alignment::Center),
    )
    .padding(lume_ui::tokens::list::ROW_PAD)
    .width(Length::Fill);
    let row = widget::row::with_children(vec![
        widget::Space::new().width(0).height(lume_ui::tokens::list::ROW_MIN_H).into(),
        body.into(),
    ])
    .align_y(Alignment::Center);
    widget::mouse_area(row).on_press(flip).into()
}

/// The keys bound to `action`, each spelled out as "Ctrl+Shift+T".
pub(crate) fn keys(config: &shortcuts::ShortcutsConfig, action: KeyBindAction) -> Vec<String> {
    config.bindings_for_action(action).0.iter().map(|b| spelled(&shortcuts::binding_display(&b.binding))).collect()
}

/// libcosmic's "Ctrl + Shift + ArrowLeft" as "Ctrl+Shift+Left".
fn spelled(binding: &str) -> String {
    binding.replace(" + ", "+").replace("Arrow", "")
}

pub(crate) fn hex(c: Option<hex_color::HexColor>) -> Color {
    c.map(|c| Color::from_rgb8(c.r, c.g, c.b)).unwrap_or(Color::BLACK)
}

/// What a palette's card shows of it: a prompt, a line under it, and dots of
/// its ANSI colors.
pub(crate) fn sample<'a>(scheme: &cosmic_term::config::ColorScheme, mono: iced::Font) -> Element<'a, Message> {
    let fg = hex(scheme.foreground);
    let blue = hex(scheme.normal.blue.or(scheme.foreground));
    let green = hex(scheme.normal.green.or(scheme.foreground));
    let dim_fg = Color { a: 0.70, ..fg };

    let line1 = widget::row::with_children(vec![
        lume_ui::text::footnote("~/lume").font(mono).class(cosmic::style::Text::Color(blue)).into(),
        lume_ui::text::footnote(" ❯ ").font(mono).class(cosmic::style::Text::Color(green)).into(),
        lume_ui::text::footnote("ls").font(mono).class(cosmic::style::Text::Color(fg)).into(),
    ])
    .align_y(Alignment::Center);
    let line2 = lume_ui::text::footnote("lume-term  lume-bar")
        .font(mono)
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(dim_fg));

    let n = &scheme.normal;
    let dots: Vec<Element<'a, Message>> = [n.blue, n.green, n.yellow, n.red, n.magenta, n.cyan]
        .into_iter()
        .map(|c| {
            let color = hex(c);
            widget::container(widget::Space::new())
                .width(6)
                .height(6)
                .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                    background: Some(Background::Color(color)),
                    border: Border { radius: 3.0.into(), ..Default::default() },
                    ..Default::default()
                })))
                .into()
        })
        .collect();

    widget::column::with_children(vec![
        line1.into(),
        line2.into(),
        widget::row::with_children(dots).spacing(4).padding([2, 0, 0, 0]).into(),
    ])
    .spacing(2)
    .into()
}

/// The grid of the palettes' cards, three in a row.
pub(crate) fn in_threes(cells: Vec<Element<'_, Message>>) -> Element<'_, Message> {
    let mut rows: Vec<Element<'_, Message>> = Vec::new();
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        let mut row: Vec<Element<'_, Message>> = cells.by_ref().take(3).collect();
        while row.len() < 3 {
            row.push(widget::Space::new().width(Length::Fill).into());
        }
        rows.push(widget::row::with_children(row).spacing(10).into());
    }
    widget::column::with_children(rows).spacing(10).into()
}

/// Mini-terminal palette card matching `docs/term-lume.html` `.pal-card`:
/// terminal preview box (`~/lume ❯ ls` / `lume-term  lume-bar`) + subtle ANSI
/// dots + palette name underneath.
fn sample_card<'a>(
    scheme: &cosmic_term::config::ColorScheme,
    selected: bool,
    accent: Color,
    mono: iced::Font,
    title: Element<'a, Message>,
) -> Element<'a, Message> {
    let bg = hex(scheme.background);
    let mini_term = widget::container(sample(scheme, mono))
    .padding([7, 8])
    .width(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
        background: Some(Background::Color(bg)),
        border: Border { radius: 7.0.into(), width: 1.0, color: Color::from_rgba(0.5, 0.5, 0.55, 0.20) },
        ..Default::default()
    })));

    let content = widget::column::with_children(vec![mini_term.into(), title]).spacing(7);
    widget::container(content)
        .padding(8)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |theme| {
            let dark = theme.cosmic().is_dark;
            let on: Color = theme.cosmic().on_bg_color().into();
            let bg_plate = if selected {
                Color { a: if dark { 0.16 } else { 0.11 }, ..accent }
            } else {
                Color { a: if dark { 0.055 } else { 0.04 }, ..on }
            };
            let border_color = if selected {
                accent
            } else {
                Color { a: if dark { 0.09 } else { 0.10 }, ..on }
            };
            iced::widget::container::Style {
                background: Some(Background::Color(bg_plate)),
                border: Border {
                    radius: 10.0.into(),
                    width: if selected { 1.5 } else { 1.0 },
                    color: border_color,
                },
                ..Default::default()
            }
        })))
        .into()
}

/// The last card of the grid: a plus and "New Palette".
fn new_palette_card<'a>() -> Element<'a, Message> {
    let content = widget::column::with_children(vec![
        widget::icon::icon(lume::icons::add()).size(18).into(),
        lume_ui::text::callout("New Palette").into(),
    ])
    .spacing(6)
    .align_x(Alignment::Center);
    let card = widget::container(content)
        .padding(8)
        .width(Length::Fill)
        .height(Length::Fixed(92.0))
        .center_x(Length::Fill)
        .center_y(Length::Fixed(92.0))
        .class(cosmic::style::Container::Custom(Box::new(|theme| {
            let dark = theme.cosmic().is_dark;
            let on: Color = theme.cosmic().on_bg_color().into();
            iced::widget::container::Style {
                background: Some(Background::Color(Color { a: if dark { 0.04 } else { 0.03 }, ..on })),
                text_color: Some(Color { a: 0.72, ..on }),
                icon_color: Some(Color { a: 0.72, ..on }),
                border: Border { radius: 10.0.into(), width: 1.0, color: Color { a: 0.11, ..on } },
                ..Default::default()
            }
        })));
    widget::mouse_area(card)
        .interaction(iced::mouse::Interaction::Pointer)
        .on_press(Message::Prefs(PrefsMsg::NewPalette))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_is_spelled_out() {
        for (from, to) in [
            ("Ctrl + Shift + T", "Ctrl+Shift+T"),
            ("Ctrl + +", "Ctrl++"),
            ("Ctrl + ,", "Ctrl+,"),
            ("Ctrl + Shift + ArrowLeft", "Ctrl+Shift+Left"),
        ] {
            assert_eq!(spelled(from), to);
        }
        let config = shortcuts::ShortcutsConfig::new(Default::default());
        for action in SHORTCUT_GROUPS.iter().flat_map(|(_, actions)| actions.iter().copied()) {
            for keys in keys(&config, action) {
                assert!(keys.is_ascii() && !keys.contains(' '), "{keys}");
            }
        }
    }

    #[test]
    fn ensure_monospace_families_loads_once_on_first_open() {
        let mut cache = Vec::new();
        let mut calls = 0usize;
        ensure_monospace_families(&mut cache, || {
            calls += 1;
            vec!["JetBrains Mono".to_string(), "SF Mono".to_string()]
        });
        assert_eq!(calls, 1);
        assert_eq!(cache.len(), 2);

        ensure_monospace_families(&mut cache, || {
            calls += 1;
            vec!["Other".to_string()]
        });
        assert_eq!(calls, 1, "subsequent opens must reuse cached families");
        assert_eq!(cache[0], "JetBrains Mono");
    }
}
