// SPDX-License-Identifier: GPL-3.0-only
//! The header's main menu, as in the GNOME Text Editor and lume-term: the
//! zoom with − and +, the file actions with their shortcuts, then the view
//! options as check items. It slides down from the "⋯" button. On the
//! popups' material (F70) it is a popup surface of its own instead, on the
//! material's card (`popup.rs`): drawn in the window, it would have nothing
//! of lume-comp's glass behind it.
//!
//! The view options are kept in cosmic-config (`org.lumeos.Edit`): see
//! [`Options`].

use cosmic::Element;
use cosmic::cosmic_config::{self, ConfigGet, ConfigSet};
use cosmic::iced::{Alignment, Length};
use cosmic::widget;
use cosmic_edit::Config;
use cosmic_text::Edit;
use lume_ui::told;

use crate::{App, Message};

pub const OPEN_MS: u64 = 220;
pub const CLOSE_MS: u64 = 100;

/// A view option of the menu.
#[derive(Clone, Copy, Debug)]
pub enum Toggle {
    WordWrap,
    LineNumbers,
    HighlightLine,
}

/// The view options kept: wrapping for every document; line numbers and the
/// current line for code and for plain text, each its own (code opens with
/// both, text with neither).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Line numbers: in code, in text.
    pub numbers: [bool; 2],
    pub line: [bool; 2],
}

impl Default for Options {
    fn default() -> Self {
        Options { numbers: [true, false], line: [true, false] }
    }
}

const NUMBERS: [&str; 2] = ["code_line_numbers", "text_line_numbers"];
const LINE: [&str; 2] = ["code_highlight_line", "text_highlight_line"];
const WRAP: &str = "word_wrap";

pub fn config_handler() -> Option<cosmic_config::Config> {
    cosmic_config::Config::new("org.lumeos.Edit", 1).map_err(|e| log::warn!("no config: {e}")).ok()
}

/// Overrides the defaults with the options saved earlier.
pub fn load(handler: Option<&cosmic_config::Config>, config: &mut Config) -> Options {
    let mut options = Options::default();
    let Some(handler) = handler else { return options };
    let get = |key: &str, value: &mut bool| {
        if let Ok(saved) = handler.get::<bool>(key) {
            *value = saved;
        }
    };
    get(WRAP, &mut config.word_wrap);
    for kind in 0..2 {
        get(NUMBERS[kind], &mut options.numbers[kind]);
        get(LINE[kind], &mut options.line[kind]);
    }
    options
}

impl App {
    /// Whether the current document shows line numbers and its current line.
    pub(crate) fn shows(&self) -> (bool, bool) {
        let kind = usize::from(self.doc().is_text());
        (self.options.numbers[kind], self.options.line[kind])
    }

    /// Flips a view option (for documents of the current one's kind) and
    /// saves it.
    pub(crate) fn toggle(&mut self, toggle: Toggle) {
        let kind = usize::from(self.doc().is_text());
        let (key, value) = match toggle {
            Toggle::WordWrap => (WRAP, &mut self.config.word_wrap),
            Toggle::LineNumbers => (NUMBERS[kind], &mut self.options.numbers[kind]),
            Toggle::HighlightLine => (LINE[kind], &mut self.options.line[kind]),
        };
        *value = !*value;
        if let Some(handler) = &self.config_handler
            && let Err(e) = handler.set(key, *value)
        {
            log::warn!("failed to save {key}: {e}");
        }
        if matches!(toggle, Toggle::WordWrap) {
            self.apply_config();
        } else {
            self.doc().tab.editor.lock().unwrap().set_redraw(true);
        }
    }

    pub(crate) fn menu_view(&self) -> Element<'_, Message> {
        let p = self.menu_anim.map(|a| a.value()).unwrap_or(1.0);
        if let Some(palette) = self.look().nevoa {
            let card = lume_ui::appear(self.nevoa_menu(palette).keys().view(), p, -6.0, 0.96);
            return crate::nevoa::under_bar(card, Message::MenuClose, Message::Nop);
        }
        let (numbers, line) = self.shows();
        let zoom = widget::row::with_children(vec![
            told::called("Zoom Out", lume_ui::circle_button(lume_ui::icons::remove(), Some(Message::ZoomOut))),
            widget::container(
                widget::button::custom(
                    widget::text::body(format!("{}%", self.zoom_percent()))
                        .font(cosmic::font::semibold())
                        .class(cosmic::style::Text::Custom(lume_ui::dim)),
                )
                .padding([6, 10])
                .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_CTL))
                .on_press(Message::ZoomReset),
            )
            .center_x(Length::Fill)
            .into(),
            told::called("Zoom In", lume_ui::circle_button(lume_ui::icons::add(), Some(Message::ZoomIn))),
        ])
        .align_y(Alignment::Center);

        let item = |label: &'static str, accel: &str, msg: Message| {
            lume_ui::menu_item(label, accel.to_string(), Message::FromMenu(Box::new(msg)))
        };
        let check = |label: &'static str, on: bool, toggle: Toggle| check_item(label, on, Message::Toggle(toggle));
        let content = widget::column::with_children(vec![
            widget::container(zoom).padding([0, 8]).into(),
            lume_ui::separator(),
            item("New Tab", "Ctrl+T", Message::NewTab),
            item("Open…", "Ctrl+O", Message::OpenDialog),
            item("Save As…", "Ctrl+Shift+S", Message::SaveAsDialog),
            lume_ui::separator(),
            check("Wrap Text", self.config.word_wrap, Toggle::WordWrap),
            check("Show Line Numbers", numbers, Toggle::LineNumbers),
            check("Highlight Current Line", line, Toggle::HighlightLine),
        ]);
        let card = lume_ui::popover_card(content).width(Length::Fixed(280.0));
        // A press on the card itself must not reach the scrim below.
        let card = widget::mouse_area(card).only_covers().on_press(Message::Nop);
        // Fades in, dropping 6 px and growing from 96 % under the button.
        let card = lume_ui::appear(card, p, -6.0, 0.96);
        told::called("Close the menu", widget::mouse_area(
            widget::container(card)
                // Under the ⋯, the last control before the `⌄`.
                .padding([lume_ui::framed::STRIP_H - 2.0, crate::chrome::MORE_X, 0.0, 0.0])
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End),
        )
        .on_press(Message::MenuClose))
    }

    /// The zoom, as a percentage of the configured font size.
    pub(crate) fn zoom_percent(&self) -> i32 {
        let base = f32::from(self.config.font_size.max(1));
        (100.0 * self.config.font_size_adjusted(self.zoom) / base).round() as i32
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

/// A menu item with a check mark on the right while `on`, as GTK's check
/// items (the menu stays open, so the change shows).
fn check_item<'a>(label: &'a str, on: bool, on_press: Message) -> Element<'a, Message> {
    let mark: Element<'a, Message> = if on {
        widget::icon::from_name("object-select-symbolic").size(16).into()
    } else {
        widget::Space::new().width(16).into()
    };
    let content = widget::row::with_children(vec![widget::text::body(label).width(Length::Fill).into(), mark])
        .spacing(24)
        .align_y(Alignment::Center);
    let item = widget::button::custom(content)
        .width(Length::Fill)
        .padding([8, 12])
        .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_POPOVER - 6.0))
        .on_press(on_press);
    told::ticked(on, item)
}
