//! The AI copilot card (modules/popouts/CopilotIsland.qml): a chat with
//! Claude at the top-right corner of the focused monitor, over
//! `lume_shell_core::copilot`. Super+Shift+Space (`lume:copilot-toggle`)
//! shows and hides it; the conversation survives hiding, and an answer keeps
//! streaming while the card is closed.
//!
//! Enter sends, Shift+Enter is a newline, Ctrl+L clears, Esc hides. While an
//! answer streams the send button becomes Stop.
//!
//! IPC (`lume-bar msg copilot <arg>`): `ask:<question>` (opens the card),
//! `stop`, `clear`, `status`; `lume-bar msg toggle copilot` as every surface.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::widget::scrollable::{Direction, Scrollbar};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Event, Length, Padding, Subscription, event};
use cosmic::widget::text_editor::{self, Binding};
use cosmic::widget::{self, container, text};
use lume_shell_core::copilot::{self, Copilot as Chat, Line, Phase, Role, Settings};
use lume_ui::palette;

use super::kit;
use super::{Cx, Placement, Screen, Shared, Surface};
use crate::Look;

const WIDTH: f32 = 440.0;
const HEADER_H: f32 = 52.0;
/// The conversation grows with the chat, then scrolls (QML: 84..520).
const BODY_MIN_H: f32 = 84.0;
const BODY_MAX_H: f32 = 520.0;
/// The composer's field: 36..120, with 12 px above and below.
const FIELD_MIN_H: f32 = 36.0;
const FIELD_MAX_H: f32 = 120.0;
const COMPOSER_PAD: f32 = 12.0;

#[derive(Debug, Clone)]
pub enum Msg {
    Edit(text_editor::Action),
    Send,
    Stop,
    Clear,
    Hide,
    /// A line of request `id`'s transport.
    Line(u64, Line),
    /// `ask:<question>` over the socket.
    Ask(String),
    Status,
}

pub struct Copilot {
    chat: Chat,
    settings: Settings,
    input: text_editor::Content<cosmic::Renderer>,
    input_id: WidgetId,
    /// Aborts the transport in flight (Stop, Clear): dropping its stream
    /// kills curl.
    transport: Option<cosmic::iced::task::Handle>,
}

impl Default for Copilot {
    fn default() -> Self {
        Copilot {
            chat: Chat::default(),
            settings: Settings::default(),
            input: text_editor::Content::new(),
            input_id: WidgetId::new("copilot-input"),
            transport: None,
        }
    }
}

impl Copilot {
    /// Sends `question`, the transport's lines coming back as `Msg::Line`.
    fn ask(&mut self, question: &str) -> Task<Msg> {
        self.settings = copilot::read_settings();
        let Some(req) = self.chat.ask(question, &self.settings) else { return Task::none() };
        let id = req.id;
        let (task, handle) =
            cosmic::iced::Task::stream(copilot::send(req)).map(move |line| cosmic::Action::App(Msg::Line(id, line))).abortable();
        self.transport = Some(handle);
        task
    }

    fn stop(&mut self) {
        if self.chat.stop()
            && let Some(handle) = self.transport.take()
        {
            handle.abort();
        }
    }
}

impl Surface for Copilot {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_copilot";
    const WIDTH: f32 = WIDTH;
    const MAX_HEIGHT: f32 = HEADER_H + 1.0 + BODY_MAX_H + 1.0 + FIELD_MAX_H + 2.0 * COMPOSER_PAD;
    const PLACEMENT: Placement = Placement::TopRight;
    /// OnDemand, never Exclusive: an overlay you keep open while working
    /// must not grab the seat.
    const KEYBOARD: bool = true;
    /// Theme.radiusHuge.
    const RADIUS: f32 = 22.0;
    /// No scrim: you read the answer while working in a window, and a
    /// popup opening or dismissed leaves it there (CopilotIsland.qml).
    const MODAL: bool = false;
    const PIECE: Option<&'static str> = Some("copilot");
    const SHORTCUT: Option<(&'static str, &'static str)> = Some(("copilot-toggle", "AI copilot: show / hide"));

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.settings = copilot::read_settings();
        widget::text_input::focus(self.input_id.clone())
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        if verb != "copilot" {
            return None;
        }
        match arg {
            "stop" => Some(Msg::Stop),
            "clear" => Some(Msg::Clear),
            "status" => Some(Msg::Status),
            // The words of an unquoted question come tab-joined (ipc.rs).
            other => other.strip_prefix("ask:").map(|q| Msg::Ask(q.replace('\t', " "))),
        }
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        // Esc and Ctrl+L when the field does not hold the focus.
        event::listen_with(|ev, status, _| {
            if status != event::Status::Ignored {
                return None;
            }
            let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = ev else { return None };
            match key.as_ref() {
                Key::Named(Named::Escape) => Some(Msg::Hide),
                Key::Character("l") if modifiers.control() => Some(Msg::Clear),
                _ => None,
            }
        })
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Edit(action) => {
                let edited = action.is_edit();
                self.input.perform(action);
                if edited {
                    cx.remeasure();
                }
                Task::none()
            }
            Msg::Send => {
                let question = self.input.text();
                if question.trim().is_empty() || self.chat.busy() {
                    return Task::none();
                }
                self.input = text_editor::Content::new();
                cx.remeasure();
                self.ask(&question)
            }
            Msg::Ask(question) => {
                cx.open();
                cx.remeasure();
                self.ask(&question)
            }
            Msg::Stop => {
                self.stop();
                cx.remeasure();
                Task::none()
            }
            Msg::Clear => {
                self.stop();
                self.chat.clear();
                cx.remeasure();
                Task::none()
            }
            Msg::Hide => {
                cx.close();
                Task::none()
            }
            Msg::Line(id, line) => {
                let end = matches!(line, Line::Exited);
                self.chat.on_line(id, line);
                if end && !self.chat.busy() {
                    self.transport = None;
                }
                cx.remeasure();
                Task::none()
            }
            Msg::Status => {
                log::info!("copilot: status {:?}", self.chat.phase);
                Task::none()
            }
        }
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = shared.look;
        widget::column::with_children(vec![
            self.header(&look),
            divider(&look),
            self.body(&look),
            divider(&look),
            self.composer(&look),
        ])
        .width(Length::Fill)
        .into()
    }
}

impl Copilot {
    fn header<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let mut actions: Vec<Element<'a, Msg>> = Vec::new();
        if !self.chat.turns.is_empty() || !self.chat.error_msg.is_empty() {
            actions.push(text_button(look, Some("Clear"), "trash", false, Msg::Clear));
        }
        actions.push(text_button(look, None, "xmark", false, Msg::Hide));
        let row = widget::row::with_children(vec![
            kit::icon("auto_awesome", 20.0, look.accent),
            widget::Space::new().width(10).into(),
            text("Copilot")
                .size(lume_ui::text::px(15.0))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
            widget::Space::new().width(8).into(),
            text(format!("{} · {}", self.settings.model, self.settings.effort))
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .width(Length::Fill)
                .into(),
            widget::Space::new().width(8).into(),
            widget::row::with_children(actions).spacing(6).align_y(Alignment::Center).into(),
        ])
        .align_y(Alignment::Center);
        container(row)
            .width(Length::Fill)
            .height(HEADER_H)
            .align_y(Alignment::Center)
            .padding(Padding { top: 0.0, right: 14.0, bottom: 0.0, left: 18.0 })
            .into()
    }

    fn body<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let chat = &self.chat;
        let empty = chat.turns.is_empty() && !chat.busy() && chat.error_msg.is_empty();
        if empty {
            return container(
                text("Ask anything. Enter sends · Shift+Enter newline · Esc hides")
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::Word)
                    .align_x(Alignment::Center)
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .width(Length::Fill)
            .height(BODY_MIN_H)
            .padding([0, 24])
            .center_x(Length::Fill)
            .center_y(BODY_MIN_H)
            .into();
        }

        let mut thread: Vec<Element<'a, Msg>> = Vec::new();
        for turn in &chat.turns {
            thread.push(match turn.role {
                Role::User => user_bubble(look, &turn.text, turn.failed),
                Role::Assistant => answer(look, &turn.text, &turn.note),
            });
        }
        // The live answer: plain text while it streams.
        if chat.busy() {
            let (s, color) = if chat.phase == Phase::Waiting {
                ("Thinking…", look.fg_subtle)
            } else {
                (chat.partial.as_str(), look.fg)
            };
            thread.push(text(s).size(lume_ui::text::px(13.0)).wrapping(Wrapping::WordOrGlyph).class(cosmic::style::Text::Color(color)).into());
        }
        if !chat.error_msg.is_empty() {
            thread.push(
                text(chat.error_msg.as_str())
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::WordOrGlyph)
                    .class(cosmic::style::Text::Color(look.danger))
                    .into(),
            );
        }
        let column = widget::column::with_children(thread)
            .spacing(12)
            .width(Length::Fill)
            .padding(Padding { top: 14.0, right: 18.0, bottom: 14.0, left: 18.0 });
        // Anchored at the bottom: the stream is followed unless scrolled up.
        let scroll = lume_ui::scroll::plain(column)
            .anchor_bottom()
            .width(Length::Fill)
            .height(Length::Shrink)
            .direction(Direction::Vertical(Scrollbar::new().width(4).scroller_width(4)));
        widget::row::with_children(vec![
            widget::Space::new().width(0).height(BODY_MIN_H).into(),
            container(scroll).width(Length::Fill).max_height(BODY_MAX_H).into(),
        ])
        .width(Length::Fill)
        .into()
    }

    fn composer<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let fg = look.fg;
        let subtle = look.fg_subtle;
        let selection = Color { a: 0.35, ..look.accent };
        let field_bg = input_bg(look);
        let busy = self.chat.busy();
        let editor = text_editor::text_editor(&self.input)
            .id(self.input_id.clone())
            .placeholder(if busy { "Answering…" } else { "Ask Claude…" })
            .context_menu(false)
            .size(lume_ui::text::px(13.0))
            .padding(Padding { top: 8.0, right: 12.0, bottom: 8.0, left: 12.0 })
            .height(Length::Shrink)
            .min_height(FIELD_MIN_H)
            .max_height(FIELD_MAX_H)
            .wrapping(Wrapping::WordOrGlyph)
            .on_action(Msg::Edit)
            .key_binding(key_binding)
            .style(move |_, _| text_editor::Style {
                background: Background::Color(field_bg),
                border: Border { radius: 12.0.into(), ..Default::default() },
                placeholder: subtle,
                value: fg,
                selection,
            });
        let send = if busy {
            text_button(look, None, "stop_fill", false, Msg::Stop)
        } else {
            text_button(look, None, "send", true, Msg::Send)
        };
        container(
            widget::row::with_children(vec![editor.into(), widget::Space::new().width(8).into(), send])
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding(Padding { top: COMPOSER_PAD, right: 14.0, bottom: COMPOSER_PAD, left: 14.0 })
        .into()
    }
}

fn key_binding(press: text_editor::KeyPress) -> Option<Binding<Msg>> {
    match press.key.as_ref() {
        Key::Named(Named::Escape) => Some(Binding::Custom(Msg::Hide)),
        Key::Named(Named::Enter) if press.modifiers.contains(Modifiers::SHIFT) => Some(Binding::Enter),
        Key::Named(Named::Enter) => Some(Binding::Custom(Msg::Send)),
        Key::Character("l") if press.modifiers.contains(Modifiers::CTRL) => Some(Binding::Custom(Msg::Clear)),
        _ => Binding::from_key_press(press),
    }
}

/// Theme.inputBg: 0.91 grey in light, white at 10 % over the card in dark.
fn input_bg(look: &Look) -> Color {
    if look.dark {
        palette::over(look.card.bg, Color::WHITE, 0.10)
    } else {
        Color::from_rgb(0.91, 0.91, 0.92)
    }
}

/// The question: a right-aligned bubble on the accent's soft fill, at most
/// 85 % of the width; faded when its answer failed.
fn user_bubble<'a>(look: &Look, s: &'a str, failed: bool) -> Element<'a, Msg> {
    let alpha = if failed { 0.55 } else { 1.0 };
    let bg = Color { a: look.accent_soft.a * alpha, ..look.accent_soft };
    let fg = Color { a: alpha, ..look.fg };
    let bubble = container(text(s).size(lume_ui::text::px(13.0)).wrapping(Wrapping::WordOrGlyph).class(cosmic::style::Text::Color(fg)))
        .padding([8, 12])
        .max_width((WIDTH - 36.0) * 0.85)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(bg.into()),
            border: Border { radius: 12.0.into(), ..Default::default() },
            ..Default::default()
        })));
    container(bubble).width(Length::Fill).align_x(Alignment::End).into()
}

/// An answer: full width, its note (Stopped., Cut off…) under it.
fn answer<'a>(look: &Look, s: &'a str, note: &'a str) -> Element<'a, Msg> {
    let mut col: Vec<Element<'a, Msg>> =
        vec![text(s).size(lume_ui::text::px(13.0)).wrapping(Wrapping::WordOrGlyph).class(cosmic::style::Text::Color(look.fg)).into()];
    if !note.is_empty() {
        col.push(text(note).size(lume_ui::text::px(11.0)).font(italic()).class(cosmic::style::Text::Color(look.fg_subtle)).into());
    }
    widget::column::with_children(col).spacing(4).width(Length::Fill).into()
}

fn italic() -> cosmic::iced::Font {
    cosmic::iced::Font { style: cosmic::iced::font::Style::Italic, ..cosmic::font::default() }
}

/// components/TextButton.qml: 24 px tall, radius 7, an optional label and an
/// icon, neutral or accent-filled.
fn text_button<'a>(look: &Look, label: Option<&'static str>, icon: &'static str, filled: bool, on_press: Msg) -> Element<'a, Msg> {
    let fg = if filled { look.fg_on_accent } else { look.fg };
    let mut parts: Vec<Element<'a, Msg>> = Vec::new();
    if let Some(label) = label {
        parts.push(
            text(label)
                .size(lume_ui::text::px(11.0))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg))
                .into(),
        );
    }
    parts.push(kit::icon(icon, 14.0, fg));

    let (rest, hover, pressed, edge) = if filled {
        let base = look.accent;
        (base, palette::over(base, Color::WHITE, 0.08), palette::over(base, Color::BLACK, 0.12), look.accent_outline)
    } else {
        let plate = look.card.bg;
        let ink = if look.dark { Color::WHITE } else { Color::BLACK };
        let (a, h, p) = if look.dark { (0.12, 0.18, 0.07) } else { (0.08, 0.14, 0.20) };
        (palette::over(plate, ink, a), palette::over(plate, ink, h), palette::over(plate, ink, p), look.card.edge)
    };
    let style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 7.0.into();
        s.border_width = 1.0;
        s.border_color = edge;
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    let pad = if label.is_some() { [0, 10] } else { [0, 5] };
    widget::button::custom(
        container(widget::row::with_children(parts).spacing(4).align_y(Alignment::Center))
            .padding(pad)
            .height(24)
            .align_y(Alignment::Center),
    )
    .height(24)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(rest)),
        disabled: Box::new(move |_| style(rest)),
        hovered: Box::new(move |_, _| style(hover)),
        pressed: Box::new(move |_, _| style(pressed)),
    })
    .on_press(on_press)
    .into()
}

fn divider<'a>(look: &Look) -> Element<'a, Msg> {
    let color = look.card.divider;
    container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(color.into()),
            ..Default::default()
        })))
        .into()
}

