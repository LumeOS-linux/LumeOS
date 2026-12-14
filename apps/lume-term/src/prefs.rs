// SPDX-License-Identifier: GPL-3.0-only
//! Preferences, modelled on Ptyxis (GNOME's terminal): a dialog over the
//! window with Appearance, Behaviour and Shortcuts pages (libadwaita view
//! switcher), palette cards, boxed lists of rows. It slides in over a fading
//! scrim. Every change is saved at once to com.system76.CosmicTerm, the
//! config the backend reads, so it also applies to COSMIC Terminal.

use std::sync::Mutex;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::{self, Alignment, Background, Border, Color, Length, Shadow, Vector};
use cosmic::widget;
use cosmic_term::Terminal;
use cosmic_term::config::{AppTheme, ColorSchemeId, ColorSchemeKind};

use crate::palettes::{self, Origin, Palette};
use cosmic_term::shortcuts::{self, KeyBindAction};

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
    Nop,
    AppTheme(AppTheme),
    Palette(String),
    Font(usize),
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
        "Clipboard",
        &[KeyBindAction::Copy, KeyBindAction::CopyOrSigint, KeyBindAction::Paste, KeyBindAction::SelectAll],
    ),
    ("Find", &[KeyBindAction::Find]),
    ("Zoom", &[KeyBindAction::ZoomIn, KeyBindAction::ZoomOut, KeyBindAction::ZoomReset]),
    ("Window", &[KeyBindAction::Settings, KeyBindAction::WindowClose]),
];

/// Opening and closing times (ms) of the dialog.
const OPEN_MS: u64 = 260;
const CLOSE_MS: u64 = 120;

/// Monospace families with at least one regular-weight face, sorted.
pub fn monospace_families() -> Vec<String> {
    let fs = iced::advanced::graphics::text::font_system();
    let mut guard = fs.write().unwrap();
    let mut names: Vec<String> = guard
        .raw()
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

impl App {
    pub(crate) fn prefs_open(&mut self, page: Page) -> Task<Message> {
        if self.prefs.is_none() || self.prefs_anim.is_some_and(|a| !a.opening()) {
            self.prefs_anim = Some(lume_ui::Anim::open(OPEN_MS));
        }
        self.prefs = Some(page);
        Task::none()
    }

    pub(crate) fn prefs_update(&mut self, msg: PrefsMsg) -> Task<Message> {
        match msg {
            PrefsMsg::Page(page) => self.prefs = Some(page),
            PrefsMsg::Close => {
                if self.prefs.is_some() && !self.prefs_anim.is_some_and(|a| !a.opening()) {
                    self.prefs_anim = Some(lume_ui::Anim::close(CLOSE_MS));
                }
                return self.focus_terminal();
            }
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
            PrefsMsg::Font(i) => {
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
                // Renaming drops the old entry's name from use.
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
                            save!(self, syntax_theme_dark, cosmic_term::config::COSMIC_THEME_DARK.to_string());
                        }
                    }
                    ColorSchemeKind::Light => {
                        save!(self, color_schemes_light, map);
                        if in_use {
                            save!(self, syntax_theme_light, cosmic_term::config::COSMIC_THEME_LIGHT.to_string());
                        }
                    }
                }
                return self.config_applied();
            }
        }
        Task::none()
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
        let go = |page| Message::Prefs(PrefsMsg::Page(page));
        let top = widget::container(
            widget::row::with_children(vec![
                widget::Space::new().width(28).into(),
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
                lume_ui::close_button(Message::Prefs(PrefsMsg::Close)),
            ])
            .align_y(Alignment::Center),
        )
        .padding([10, 12])
        .class(cosmic::style::Container::Custom(Box::new(|theme| {
            let mut edge: Color = theme.cosmic().on_bg_color().into();
            edge.a = 0.08;
            iced::widget::container::Style {
                border: Border { width: 0.0, ..Default::default() },
                shadow: Shadow { color: edge, offset: Vector::new(0.0, 1.0), blur_radius: 0.0 },
                ..Default::default()
            }
        })));

        let body = match page {
            Page::Appearance => self.appearance_page(),
            Page::Behaviour => self.behaviour_page(),
            Page::Shortcuts => self.shortcuts_page(),
        };
        let card = widget::container(
            widget::column::with_children(vec![
                top.into(),
                // The scrollbar stays clear of the dialog's rounded corners.
                widget::container(
                    widget::scrollable(widget::container(body).padding([18, 28, 28, 32]).width(Length::Fill))
                        .direction(lume_ui::thin_scrollbar())
                        .class(cosmic::style::iced::Scrollable::Minimal)
                        .height(Length::Fill),
                )
                .padding([0, 0, 4, 0])
                .into(),
            ]),
        )
        .width(Length::Fill)
        .max_width(720.0)
        .height(Length::Fill)
        .max_height(780.0)
        .class(cosmic::style::Container::Custom(Box::new(|theme| {
            let cosmic = theme.cosmic();
            let mut edge: Color = cosmic.on_bg_color().into();
            edge.a = 0.08;
            iced::widget::container::Style {
                background: Some(Background::Color(cosmic.bg_color().into())),
                text_color: Some(cosmic.on_bg_color().into()),
                icon_color: Some(cosmic.on_bg_color().into()),
                border: Border { radius: lume_ui::tokens::RADIUS_DIALOG.into(), width: 1.0, color: edge },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.40),
                    offset: Vector::new(0.0, 8.0),
                    blur_radius: 32.0,
                },
                ..Default::default()
            }
        })));
        let card = widget::mouse_area(card).on_press(Message::Prefs(PrefsMsg::Nop));
        // Fades in and settles from 94 % over a scrim that fades in, as
        // libadwaita's dialogs.
        let card = lume_ui::appear(card, p, 8.0, 0.94);
        widget::mouse_area(
            widget::container(card)
                .padding(24)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.30 * p))),
                    ..Default::default()
                }))),
        )
        .on_press(Message::Prefs(PrefsMsg::Close))
        .into()
    }

    fn appearance_page(&self) -> Element<'_, Message> {
        if let Some(draft) = &self.draft {
            return self.palette_editor(draft);
        }
        let kind = self.color_scheme_kind();
        let current = self.config.syntax_theme(kind, None).0;
        // Custom ones, COSMIC's, Ptyxis' main ones; all of Ptyxis' on demand.
        let rank = |p: &Palette| match p.origin {
            Origin::Custom(_) => 0,
            Origin::Cosmic => 1,
            Origin::Primary => 2,
            Origin::Bundled => 3,
        };
        let mut shown: Vec<&Palette> = self
            .palettes
            .iter()
            .filter(|p| p.kind == kind && (self.show_all_palettes || p.origin != Origin::Bundled || p.name == current))
            .collect();
        shown.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        let mut cells: Vec<Element<'_, Message>> =
            shown.iter().map(|p| self.palette_card(p, p.name == current)).collect();
        cells.push(new_palette_card());
        // Three cards a row, as Ptyxis lays them out.
        let mut rows: Vec<Element<'_, Message>> = Vec::new();
        let mut cells = cells.into_iter().peekable();
        while cells.peek().is_some() {
            let mut row: Vec<Element<'_, Message>> = cells.by_ref().take(3).collect();
            while row.len() < 3 {
                row.push(widget::Space::new().width(Length::Fill).into());
            }
            rows.push(widget::row::with_children(row).spacing(14).into());
        }
        let bundled = self.palettes.iter().filter(|p| p.kind == kind && p.origin == Origin::Bundled).count();
        let palettes = widget::column::with_children(vec![
            widget::column::with_children(rows).spacing(14).into(),
            lume_ui::list(vec![lume_ui::switch_row(
                "Show All Palettes",
                Some(Box::leak(format!("{bundled} more from Ptyxis").into_boxed_str())),
                self.show_all_palettes,
                |v| Message::Prefs(PrefsMsg::ShowAllPalettes(v)),
            )]),
        ])
        .spacing(18);

        let font_index = self.font_names.iter().position(|n| *n == self.config.font_name);
        let size = self.config.font_size;
        let font = lume_ui::list(vec![
            lume_ui::row(
                "Font",
                None,
                widget::dropdown(&self.font_names, font_index, |i| Message::Prefs(PrefsMsg::Font(i))),
            ),
            lume_ui::row(
                "Size",
                None,
                lume_ui::spin(
                    format!("{size}"),
                    (size > 6).then(|| Message::Prefs(PrefsMsg::FontSize(size - 1))),
                    (size < 40).then(|| Message::Prefs(PrefsMsg::FontSize(size + 1))),
                ),
            ),
        ]);

        // No transparency of its own: an opaque window (the shell's
        // settings make windows translucent, never an app).

        widget::column::with_children(vec![
            lume_ui::group("Palette", palettes),
            lume_ui::group("Font", font),
        ])
        .spacing(28)
        .into()
    }

    fn behaviour_page(&self) -> Element<'_, Message> {
        let tabs = lume_ui::list(vec![lume_ui::switch_row(
            "New Tabs Use the Current Directory",
            Some("Open new tabs in the directory of the current one"),
            self.config.tab_new_inherit_working_directory,
            |v| Message::Prefs(PrefsMsg::InheritDir(v)),
        )]);
        let text = lume_ui::list(vec![lume_ui::switch_row(
            "Bright Bold Text",
            Some("Show bold text in the bright palette colors"),
            self.config.use_bright_bold,
            |v| Message::Prefs(PrefsMsg::BrightBold(v)),
        )]);
        widget::column::with_children(vec![lume_ui::group("Tabs", tabs), lume_ui::group("Text", text)])
            .spacing(28)
            .into()
    }

    /// A Ptyxis palette card: the name and a sample line in the palette's own
    /// colors and the terminal font, six color chips; the current one ringed.
    /// Custom palettes carry an edit button.
    fn palette_card<'a>(&'a self, p: &'a Palette, selected: bool) -> Element<'a, Message> {
        let mut name_row: Vec<Element<'a, Message>> = vec![
            lume_ui::text::emphasized(p.name.as_str(), lume_ui::text::Style::Body)
                .class(cosmic::style::Text::Color(hex(p.scheme.foreground)))
                .width(Length::Fill)
                .into(),
        ];
        if matches!(p.origin, Origin::Custom(_)) {
            let fg = hex(p.scheme.foreground);
            name_row.push(
                widget::button::custom(widget::icon::from_name("document-edit-symbolic").size(14))
                    .padding(4)
                    .class(cosmic::style::Button::Custom {
                        active: Box::new(move |_, _| {
                            let mut s = widget::button::Style::new();
                            s.icon_color = Some(Color { a: 0.7, ..fg });
                            s.border_radius = 6.0.into();
                            s
                        }),
                        disabled: Box::new(|_| widget::button::Style::new()),
                        hovered: Box::new(move |_, _| {
                            let mut s = widget::button::Style::new();
                            s.icon_color = Some(fg);
                            s.background = Some(Background::Color(Color { a: 0.12, ..fg }));
                            s.border_radius = 6.0.into();
                            s
                        }),
                        pressed: Box::new(move |_, _| {
                            let mut s = widget::button::Style::new();
                            s.icon_color = Some(fg);
                            s.background = Some(Background::Color(Color { a: 0.2, ..fg }));
                            s.border_radius = 6.0.into();
                            s
                        }),
                    })
                    .on_press(Message::Prefs(PrefsMsg::EditPalette(p.name.clone())))
                    .into(),
            );
        }
        let card = sample_card(&p.scheme, selected, self.term_font, widget::row::with_children(name_row).into());
        widget::mouse_area(card)
            .interaction(iced::mouse::Interaction::Pointer)
            .on_press(Message::Prefs(PrefsMsg::Palette(p.name.clone())))
            .into()
    }

    /// The palette editor: name, the window colors and the 16 terminal
    /// colors as hex fields with swatches, a live preview card on top.
    fn palette_editor<'a>(&'a self, d: &'a Draft) -> Element<'a, Message> {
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
                false,
                self.term_font,
                lume_ui::text::emphasized(
                    if d.name.trim().is_empty() { "Custom Palette".to_string() } else { d.name.clone() },
                    lume_ui::text::Style::Body,
                )
                    .class(cosmic::style::Text::Color(hex(scheme.foreground)))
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
            widget::container(preview).max_width(260.0).into(),
            lume_ui::group("Palette", name),
            lume_ui::group("Window", window),
            lume_ui::group("Colors", normal),
            lume_ui::group("Bright Colors", bright),
            widget::row::with_children(actions).spacing(10).align_y(Alignment::Center).into(),
        ])
        .spacing(24)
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
                        let keys = accel(&config, action);
                        let keys = if keys.is_empty() { "Disabled".to_string() } else { keys };
                        lume_ui::row(
                            shortcuts::action_label(action),
                            None,
                            lume_ui::text::body(keys).class(cosmic::style::Text::Custom(lume_ui::dim)),
                        )
                    })
                    .collect();
                lume_ui::group(title, lume_ui::list(rows))
            })
            .collect();
        widget::column::with_children(groups).spacing(28).into()
    }
}

/// The keys bound to `action`, as "Ctrl + Shift + T, …".
pub(crate) fn accel(config: &shortcuts::ShortcutsConfig, action: KeyBindAction) -> String {
    config
        .bindings_for_action(action)
        .0
        .iter()
        .map(|b| shortcuts::binding_display(&b.binding))
        .collect::<Vec<_>>()
        .join(", ")
}

fn hex(c: Option<hex_color::HexColor>) -> Color {
    c.map(|c| Color::from_rgb8(c.r, c.g, c.b)).unwrap_or(Color::BLACK)
}

/// The palette card's face: `title` on the palette's background, a sample
/// line in its foreground and the terminal font, six chips.
fn sample_card<'a>(
    scheme: &cosmic_term::config::ColorScheme,
    selected: bool,
    mono: iced::Font,
    title: Element<'a, Message>,
) -> Element<'a, Message> {
    let bg = hex(scheme.background);
    let fg = hex(scheme.foreground);
    let n = &scheme.normal;
    let chips: Vec<Element<'a, Message>> = [n.red, n.green, n.yellow, n.blue, n.magenta, n.cyan]
        .into_iter()
        .map(|c| {
            let color = hex(c);
            Element::from(widget::container(widget::Space::new()).width(Length::Fill).height(20).class(
                cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                    background: Some(Background::Color(color)),
                    border: Border { radius: 6.0.into(), ..Default::default() },
                    ..Default::default()
                })),
            ))
        })
        .collect();
    let content = widget::column::with_children(vec![
        title,
        // The terminal's own font (the user's pick), at Body's size.
        lume_ui::text::body("The quick brown fox jumps over the lazy dog")
            .font(mono)
            .class(cosmic::style::Text::Color(fg))
            .into(),
        widget::row::with_children(chips).spacing(5).into(),
    ])
    .spacing(10);
    widget::container(content)
        .padding(14)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |theme| {
            let on: Color = theme.cosmic().on_bg_color().into();
            iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border {
                    radius: lume_ui::tokens::RADIUS_GROUP.into(),
                    width: if selected { 2.0 } else { 1.0 },
                    color: if selected { Color { a: 0.80, ..on } } else { Color { a: 0.07, ..on } },
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if theme.cosmic().is_dark { 0.28 } else { 0.08 }),
                    offset: Vector::new(0.0, 1.0),
                    blur_radius: 6.0,
                },
                ..Default::default()
            }
        })))
        .into()
}

/// The last card of the grid: a plus and "New Palette".
fn new_palette_card<'a>() -> Element<'a, Message> {
    let content = widget::column::with_children(vec![
        widget::icon::icon(lume_ui::icons::add()).size(20).into(),
        lume_ui::text::body("New Palette").into(),
    ])
    .spacing(8)
    .align_x(Alignment::Center);
    let card = widget::container(content)
        .padding(14)
        .width(Length::Fill)
        .height(Length::Fixed(118.0))
        .center_x(Length::Fill)
        .center_y(Length::Fixed(118.0))
        .class(cosmic::style::Container::Custom(Box::new(|theme| {
            let on: Color = theme.cosmic().on_bg_color().into();
            iced::widget::container::Style {
                background: Some(Background::Color(Color { a: 0.04, ..on })),
                text_color: Some(Color { a: 0.75, ..on }),
                icon_color: Some(Color { a: 0.75, ..on }),
                border: Border { radius: lume_ui::tokens::RADIUS_GROUP.into(), width: 1.0, color: Color { a: 0.10, ..on } },
                ..Default::default()
            }
        })));
    widget::mouse_area(card)
        .interaction(iced::mouse::Interaction::Pointer)
        .on_press(Message::Prefs(PrefsMsg::NewPalette))
        .into()
}
