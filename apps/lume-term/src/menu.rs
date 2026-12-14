// SPDX-License-Identifier: GPL-3.0-only
//! The header's main menu, as in Ptyxis: the interface style (follow system,
//! light, dark) as three swatches, the zoom with − and +, then the actions
//! with their shortcuts. A right click in the terminal opens it; it slides
//! down at the header's right end.

use cosmic::Element;
use cosmic::iced::{self, Alignment, Background, Border, Color, Length};
use cosmic::widget;
use cosmic_term::config::AppTheme;
use cosmic_term::shortcuts::{self, KeyBindAction};

use crate::prefs::{self, Page, PrefsMsg};
use crate::{App, Message};

pub const OPEN_MS: u64 = 220;
pub const CLOSE_MS: u64 = 100;

impl App {
    pub(crate) fn menu_view(&self) -> Element<'_, Message> {
        let p = self.menu_anim.map(|a| a.value()).unwrap_or(1.0);
        let config = shortcuts::ShortcutsConfig::new(self.config.shortcuts_custom.clone());
        let theme = self.config.app_theme;
        let styles = widget::row::with_children(vec![
            swatch(Swatch::System, theme == AppTheme::System),
            swatch(Swatch::Light, theme == AppTheme::Light),
            swatch(Swatch::Dark, theme == AppTheme::Dark),
        ])
        .spacing(18)
        .align_y(Alignment::Center);

        let zoom = widget::row::with_children(vec![
            lume_ui::circle_button(lume_ui::icons::remove(), Some(Message::Zoom(-1))),
            widget::container(
                lume_ui::text::emphasized(format!("{}%", self.zoom_percent()), lume_ui::text::Style::Body)
                    .class(cosmic::style::Text::Custom(lume_ui::dim)),
            )
            .center_x(Length::Fill)
            .into(),
            lume_ui::circle_button(lume_ui::icons::add(), Some(Message::Zoom(1))),
        ])
        .align_y(Alignment::Center);

        let item = |label: &'static str, action: Option<KeyBindAction>, msg: Message| {
            let keys = action.map(|a| prefs::accel(&config, a)).unwrap_or_default();
            lume_ui::menu_item(label, keys.split(", ").next().unwrap_or("").to_string(), Message::FromMenu(Box::new(msg)))
        };
        let content = widget::column::with_children(vec![
            widget::container(styles).center_x(Length::Fill).padding([8, 0, 2, 0]).into(),
            lume_ui::separator(),
            widget::container(zoom).padding([0, 8]).into(),
            lume_ui::separator(),
            item("New Tab", Some(KeyBindAction::TabNew), Message::TabNew),
            item("Find", Some(KeyBindAction::Find), Message::Find(true)),
            lume_ui::separator(),
            item("Preferences", Some(KeyBindAction::Settings), Message::PrefsOpen),
            item("Keyboard Shortcuts", None, Message::Prefs(PrefsMsg::Page(Page::Shortcuts))),
        ]);
        let card = lume_ui::popover_card(content).width(Length::Fixed(300.0));
        let card = widget::mouse_area(card).on_press(Message::Prefs(PrefsMsg::Nop));
        // Fades in, dropping 6 px and growing from 96 % under the button.
        let card = lume_ui::appear(card, p, -6.0, 0.96);
        widget::mouse_area(
            widget::container(card)
                .padding([lume_ui::tokens::HEADER_COMPACT_H - 2.0, 6.0, 0.0, 0.0])
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End),
        )
        .on_press(Message::MenuClose)
        .into()
    }

    /// The active tab's zoom, as a percentage of the configured font size.
    fn zoom_percent(&self) -> i32 {
        let base = f32::from(self.config.font_size.max(1));
        let step = f32::from(self.config.font_size_zoom_step_mul_100) / 100.0;
        let adj = self.active_terminal().map(|t| t.lock().unwrap().zoom_adj()).unwrap_or(0);
        (100.0 * (base + f32::from(adj) * step) / base).round() as i32
    }

    pub(crate) fn menu_frame(&mut self) {
        if let Some(anim) = self.menu_anim
            && !anim.running()
        {
            if !anim.opening() {
                self.menu = false;
            }
            self.menu_anim = None;
        }
    }

    pub(crate) fn menu_set(&mut self, open: bool) {
        if open && !self.menu {
            self.menu = true;
            self.menu_anim = Some(lume_ui::Anim::open(OPEN_MS));
        } else if !open && self.menu && !self.menu_anim.is_some_and(|a| !a.opening()) {
            self.menu_anim = Some(lume_ui::Anim::close(CLOSE_MS));
        }
    }
}

#[derive(Clone, Copy)]
enum Swatch {
    System,
    Light,
    Dark,
}

/// Ptyxis' style swatch: a 40 px disc (half light, half dark for "follow
/// system"), ringed in the accent when chosen.
fn swatch<'a>(kind: Swatch, selected: bool) -> Element<'a, Message> {
    const LIGHT: Color = Color::from_rgb(0.98, 0.98, 0.98);
    const DARK: Color = Color::from_rgb(0.14, 0.14, 0.15);
    let background: Background = match kind {
        Swatch::System => iced::gradient::Linear::new(iced::Radians(std::f32::consts::FRAC_PI_2))
            .add_stop(0.0, LIGHT)
            .add_stop(0.5, LIGHT)
            .add_stop(0.5, DARK)
            .add_stop(1.0, DARK)
            .into(),
        Swatch::Light => LIGHT.into(),
        Swatch::Dark => DARK.into(),
    };
    let disc = widget::container(widget::Space::new())
        .width(40)
        .height(40)
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: Some(background),
            border: Border { radius: 20.0.into(), width: 1.0, color: Color::from_rgba(0.0, 0.0, 0.0, 0.15) },
            ..Default::default()
        })));
    let ring = widget::container(disc)
        .padding(3)
        .class(cosmic::style::Container::Custom(Box::new(move |theme| iced::widget::container::Style {
            border: Border {
                radius: 23.0.into(),
                width: 2.0,
                color: if selected { theme.cosmic().accent_color().into() } else { Color::TRANSPARENT },
            },
            ..Default::default()
        })));
    let theme = match kind {
        Swatch::System => AppTheme::System,
        Swatch::Light => AppTheme::Light,
        Swatch::Dark => AppTheme::Dark,
    };
    widget::mouse_area(ring)
        .interaction(iced::mouse::Interaction::Pointer)
        .on_press(Message::Prefs(PrefsMsg::AppTheme(theme)))
        .into()
}
