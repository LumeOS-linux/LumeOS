// SPDX-License-Identifier: GPL-3.0-only
//! Unsaved-changes confirmation dialog for closing a single modified tab.
//!
//! Closing the window or quitting (`Ctrl+Q`, compositor close, `on_app_exit`)
//! does not prompt: unsaved edits are persisted as session drafts instead.
//! Closing an individual modified tab (`Ctrl+W`, tab `×`), including the last
//! tab, still asks whether to save or discard.

use cosmic::iced::keyboard::{Event as KeyEvent, Key, key::Named};
use cosmic::iced::{Alignment, Background, Event, Length, Subscription, event, window};
use cosmic::{Element, theme, widget};

use crate::doc::Doc;

#[derive(Clone, Debug)]
pub enum Msg {
    /// The compositor requested closing a window.
    WindowClose(window::Id),
    /// Escape pressed while the confirmation dialog is open.
    Escape(window::Id),
    Cancel,
    Discard,
    Save,
}

/// Follow-up action for `App` after a close-flow transition.
pub enum Outcome {
    None,
    /// Return keyboard focus to the text box after dismissing the dialog.
    Focus,
    /// Force-close a tab (exits when it is the last tab).
    CloseTab(usize),
    /// Open Save As for this untitled tab before finishing the close/quit.
    SaveAs(usize),
    /// Nothing was written: the tab stays, with a notice that asks.
    UpdateTitle,
    /// Tell why this tab could not be saved; it stays.
    NotSaved(usize, std::io::ErrorKind),
    /// Exit the application immediately.
    Exit,
}

#[derive(Default)]
pub struct State {
    /// Tab index currently awaiting close confirmation.
    prompt: Option<usize>,
    /// Tab index waiting to close once its Save As dialog finishes.
    pending: Option<usize>,
}

impl State {
    pub fn is_open(&self) -> bool {
        self.prompt.is_some()
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn abort_pending(&mut self) {
        self.pending = None;
    }

    /// Starts closing tab `index`. Returns true when a confirmation dialog was
    /// opened (caller should activate `index` and leave the tab open).
    pub fn request_tab(&mut self, docs: &[Doc], index: usize) -> bool {
        if docs.get(index).is_some_and(|d| d.dirty) {
            self.prompt = Some(index);
            self.pending = None;
            true
        } else {
            false
        }
    }

    /// Quits without prompting; the caller persists the session and drafts.
    pub fn request_quit(&mut self) -> Outcome {
        self.prompt = None;
        self.pending = None;
        Outcome::Exit
    }

    pub fn update(&mut self, msg: Msg, docs: &mut [Doc], main_window: Option<window::Id>) -> Outcome {
        match msg {
            Msg::WindowClose(id) => {
                if main_window == Some(id) {
                    self.request_quit()
                } else {
                    Outcome::None
                }
            }
            Msg::Escape(id) => {
                if main_window == Some(id) && self.prompt.take().is_some() {
                    self.pending = None;
                    Outcome::Focus
                } else {
                    Outcome::None
                }
            }
            Msg::Cancel => {
                if self.prompt.take().is_some() {
                    self.pending = None;
                    Outcome::Focus
                } else {
                    Outcome::None
                }
            }
            Msg::Discard => {
                let Some(index) = self.prompt.take() else {
                    return Outcome::None;
                };
                self.pending = None;
                Outcome::CloseTab(index)
            }
            Msg::Save => {
                let Some(index) = self.prompt.take() else {
                    return Outcome::None;
                };
                let Some(doc) = docs.get_mut(index) else {
                    return Outcome::None;
                };
                if doc.asks_to_save() {
                    // The tab stays, with the notice that asks.
                    Outcome::UpdateTitle
                } else if doc.path().is_some() {
                    let saved = doc.save();
                    doc.refresh();
                    match saved {
                        Ok(()) => Outcome::CloseTab(index),
                        Err(e) => Outcome::NotSaved(index, e.kind()),
                    }
                } else {
                    self.pending = Some(index);
                    Outcome::SaveAs(index)
                }
            }
        }
    }

    /// Continues closing a tab after its Save As dialog finishes.
    /// If the user cancelled or saving failed, the close is aborted.
    pub fn after_save_as(&mut self, saved: bool) -> Outcome {
        let Some(index) = self.pending.take() else {
            return Outcome::None;
        };
        if saved { Outcome::CloseTab(index) } else { Outcome::Focus }
    }

    /// Modal confirmation dialog rendered through `Application::dialog`.
    pub fn view<'a, M: Clone + 'static>(
        &self,
        docs: &'a [Doc],
        map: impl Fn(Msg) -> M + Copy + 'static,
    ) -> Option<Element<'a, M>> {
        let doc = docs.get(self.prompt?)?;
        Some(single_dialog(doc.title.as_str(), map))
    }
}

/// Captures Escape while the modal dialog is open, even if the focused text box
/// underneath consumes Escape itself.
pub fn escape_subscription() -> Subscription<Msg> {
    event::listen_with(|event, _status, window_id| match event {
        Event::Keyboard(KeyEvent::KeyPressed { key: Key::Named(Named::Escape), .. }) => Some(Msg::Escape(window_id)),
        _ => None,
    })
}

fn single_dialog<'a, M: Clone + 'static>(name: &str, map: impl Fn(Msg) -> M + Copy + 'static) -> Element<'a, M> {
    let space = theme::spacing();
    let body = format!("\"{name}\" contains unsaved changes. Changes which are not saved will be permanently lost.");
    let content = widget::column::with_children(vec![
        widget::text::title4("Save Changes?").into(),
        widget::text::body(body).class(cosmic::style::Text::Custom(lume_ui::dim)).into(),
        action_row(map),
    ])
    .spacing(space.space_m);
    dialog_card(content.into())
}

fn action_row<'a, M: Clone + 'static>(map: impl Fn(Msg) -> M + Copy + 'static) -> Element<'a, M> {
    let space = theme::spacing();
    widget::row::with_children(vec![
        widget::button::standard("Cancel").on_press(map(Msg::Cancel)).into(),
        widget::space::horizontal().into(),
        widget::button::destructive("Discard").on_press(map(Msg::Discard)).into(),
        widget::button::suggested("Save").on_press(map(Msg::Save)).into(),
    ])
    .spacing(space.space_xs)
    .align_y(Alignment::Center)
    .into()
}

fn dialog_card<'a, M: 'a>(content: Element<'a, M>) -> Element<'a, M> {
    widget::container(content)
        .padding(20)
        .width(Length::Fixed(440.0))
        .class(cosmic::style::Container::Custom(Box::new(|theme: &cosmic::Theme| {
            let mut style = lume_ui::card_style(theme);
            // Opaque: transparency comes from the compositor, never the app.
            if let Some(Background::Color(mut bg)) = style.background {
                bg.a = 1.0;
                style.background = Some(Background::Color(bg));
            }
            style.border.radius = lume_ui::tokens::RADIUS_DIALOG.into();
            style
        })))
        .into()
}
