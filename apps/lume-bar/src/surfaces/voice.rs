//! Voice dictation review card (VoiceIsland.qml) and IPC controller for
//! `lume_shell_core::voice`.
//!
//! Recording runs with the card CLOSED (the bar pill shows feedback while
//! speaking so keyboard focus is never stolen from the user's active window).
//! When transcription finishes — or fails — the card opens by itself with
//! exclusive keyboard focus for review: Ctrl+Enter inserts into the previously
//! focused window (`lume_shell_core::insert`, or copies where it cannot), Enter
//! copies (`wl-copy`), Shift+Enter adds a newline, Esc discards.
//!
//! IPC syntax (`lume-bar msg voice <arg>`):
//! - `toggle`  — start recording, or stop & transcribe (inert while transcribing)
//! - `start`   — start recording
//! - `stop`    — stop recording (SIGINT) and transcribe
//! - `cancel`  — abort recording (SIGINT) and discard audio
//! - `status`  — log current phase (`idle`, `rec M:SS`, `transcribing`, `error`)
//! - `lang:<xx>` (or `lang=<xx>`) — set ISO-639-1 language code (default `pt`)

use std::rc::Rc;

use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Event, Length, Padding, Subscription, event};
use cosmic::widget::text_editor::{self, Binding};
use cosmic::widget::{self, container, svg, text};
use lume_shell_core::voice::{self, Phase, RecNext, RecOutcome, RecTask, TranscribeTask};
use lume_ui::palette;
use lume_ui::shell::button::{Kind, Size, button};
use lume_ui::text::Style;

use super::clipboard::picker::{Skin, symbol};
use super::kit::{self, nevoa};
use super::{Cx, Placement, Screen, Shared, Surface, run};
use crate::{F7_SCALE, Look};

// Inline Material 24x24 glyphs not bundled in assets/icons.
const ERROR_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm1 15h-2v-2h2v2zm0-4h-2V7h2v6z"/></svg>"##;
const KEYBOARD_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M20 5H4c-1.1 0-1.99.9-1.99 2L2 17c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V7c0-1.1-.9-2-2-2zm-9 3h2v2h-2V8zm0 3h2v2h-2v-2zM8 8h2v2H8V8zm0 3h2v2H8v-2zm-1 2H5v-2h2v2zm0-3H5V8h2v2zm9 7H8v-2h8v2zm0-4h-2v-2h2v2zm0-3h-2V8h2v2zm3 3h-2v-2h2v2zm0-3h-2V8h2v2z"/></svg>"##;

const EDITOR_MIN_H: f32 = 96.0;
const EDITOR_MAX_H: f32 = 360.0;
const HEADER_H: f32 = 60.0;
const FOOTER_H: f32 = 52.0;

#[derive(Debug, Clone)]
pub enum Msg {
    Toggle,
    Start,
    Stop,
    Cancel,
    SetLang(String),
    Status,
    Tick,
    RecFinished(u64, RecOutcome),
    Transcribed(u64, Result<String, String>),
    Edit(text_editor::Action),
    Copy,
    Insert,
    Discard,
    ReRecord,
}

pub struct Voice {
    engine: voice::Voice,
    editor: text_editor::Content<cosmic::Renderer>,
    editor_id: WidgetId,
    /// Cached Unicode scalar count of the editor buffer for the header label.
    char_count: usize,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            engine: voice::Voice::new(),
            editor: text_editor::Content::new(),
            editor_id: WidgetId::new("voice-editor"),
            char_count: 0,
        }
    }
}

impl Voice {
    fn load_editor_from_engine(&mut self) {
        let content = text_editor::Content::with_text(self.engine.text());
        self.char_count = self.engine.text().chars().count();
        self.editor = content;
        self.editor.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
    }

    fn spawn_rec(task: Option<RecTask>) -> Task<Msg> {
        match task {
            Some(t) => cosmic::task::future(async move {
                let (id, outcome) = t.run().await;
                Msg::RecFinished(id, outcome)
            }),
            None => Task::none(),
        }
    }

    fn spawn_transcribe(task: TranscribeTask) -> Task<Msg> {
        cosmic::task::future(async move {
            let (id, result) = task.run().await;
            Msg::Transcribed(id, result)
        })
    }
}

impl Surface for Voice {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_voice";
    const WIDTH: f32 = 644.0;
    const MAX_HEIGHT: f32 = HEADER_H + 1.0 + EDITOR_MAX_H + 1.0 + FOOTER_H;
    const SERVICES: &'static [&'static str] = &[];
    const PLACEMENT: Placement = Placement::Center;
    const KEYBOARD_EXCLUSIVE: bool = true;
    /// The QML VoiceIsland too.
    const PIECE: Option<&'static str> = Some("voice");
    /// Starts and stops the recording with the card closed (a plain
    /// SHORTCUT would toggle the card).
    const SHORTCUT_IPC: Option<(&'static str, &'static str, &'static str, &'static str)> =
        Some(("voice-toggle", "Voice dictation: start / stop", "voice", "toggle"));

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.load_editor_from_engine();
        if self.engine.is_error() {
            Task::none()
        } else {
            widget::text_input::focus(self.editor_id.clone())
        }
    }

    fn on_close(&mut self) {
        // Re-record closes the card while starting a new recording; keep active
        // sessions intact and only clear completed/error results.
        if !self.engine.busy() {
            self.engine.clear();
        }
        self.editor = text_editor::Content::new();
        self.char_count = 0;
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        if verb != "voice" {
            return None;
        }
        match arg {
            "toggle" => Some(Msg::Toggle),
            "start" => Some(Msg::Start),
            "stop" => Some(Msg::Stop),
            "cancel" => Some(Msg::Cancel),
            "status" => Some(Msg::Status),
            other => other
                .strip_prefix("lang:")
                .or_else(|| other.strip_prefix("lang="))
                .filter(|code| !code.is_empty())
                .map(|code| Msg::SetLang(code.to_string())),
        }
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        let mut subs = Vec::new();
        if self.engine.phase() == Phase::Rec {
            subs.push(cosmic::iced::time::every(voice::TICK_INTERVAL).map(|_| Msg::Tick));
        }
        if open {
            // Fallback key handler when the editor is not shown (error card) or
            // does not currently hold focus.
            subs.push(event::listen_with(|ev, status, _| {
                if status != event::Status::Ignored {
                    return None;
                }
                let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = ev else {
                    return None;
                };
                match key.as_ref() {
                    Key::Named(Named::Escape) => Some(Msg::Discard),
                    Key::Named(Named::Enter) => {
                        if modifiers.control() {
                            Some(Msg::Insert)
                        } else if !modifiers.shift() {
                            Some(Msg::Copy)
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            }));
        }
        if subs.is_empty() {
            Subscription::none()
        } else {
            Subscription::batch(subs)
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Toggle => Self::spawn_rec(self.engine.toggle()),
            Msg::Start => Self::spawn_rec(self.engine.start()),
            Msg::Stop => {
                self.engine.stop();
                Task::none()
            }
            Msg::Cancel => {
                self.engine.cancel();
                Task::none()
            }
            Msg::SetLang(code) => {
                self.engine.set_language(&code);
                Task::none()
            }
            Msg::Status => {
                log::info!("voice: status {}", self.engine.status_line());
                Task::none()
            }
            Msg::Tick => {
                self.engine.tick();
                Task::none()
            }
            Msg::RecFinished(id, outcome) => match self.engine.on_rec_finished(id, outcome) {
                RecNext::None => Task::none(),
                RecNext::Transcribe(task) => Self::spawn_transcribe(task),
                RecNext::Ready => {
                    self.load_editor_from_engine();
                    cx.remeasure();
                    cx.open();
                    Task::none()
                }
            },
            Msg::Transcribed(id, result) => {
                if self.engine.on_transcribed(id, result) {
                    self.load_editor_from_engine();
                    cx.remeasure();
                    cx.open();
                    if !self.engine.is_error() {
                        return widget::text_input::focus(self.editor_id.clone());
                    }
                }
                Task::none()
            }
            Msg::Edit(action) => {
                let edited = action.is_edit();
                self.editor.perform(action);
                if edited {
                    self.char_count = self.editor.text().chars().count();
                    cx.remeasure();
                }
                Task::none()
            }
            Msg::Copy => {
                if self.engine.is_error() {
                    return Task::none();
                }
                let text = self.editor.text().trim().to_string();
                cx.close();
                if text.is_empty() {
                    Task::none()
                } else {
                    run(voice::copy_to_clipboard(text))
                }
            }
            Msg::Insert => {
                if self.engine.is_error() {
                    return Task::none();
                }
                let text = self.editor.text().trim().to_string();
                cx.close();
                if text.is_empty() {
                    Task::none()
                } else if self.engine.has_typer() {
                    run(voice::type_into_focused(text))
                } else {
                    run(voice::copy_to_clipboard(text))
                }
            }
            Msg::Discard => {
                cx.close();
                Task::none()
            }
            Msg::ReRecord => {
                cx.close();
                Self::spawn_rec(self.engine.start())
            }
        }
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let is_error = self.engine.is_error();
        let has_typer = self.engine.has_typer();

        // --- header (60 px) ---
        let head_icon: Element<'a, Msg> = if is_error {
            inline_svg(ERROR_SVG, 22.0, look.danger)
        } else {
            kit::icon("mic_fill", 22.0 * F7_SCALE, kit::accent_ink(look, Color::TRANSPARENT))
        };
        let mut head_items: Vec<Element<'a, Msg>> = vec![
            head_icon,
            widget::Space::new().width(13).into(),
            text(if is_error { "Transcription failed" } else { "Transcription" })
                .size(if nevoa() { Style::Title3.size() } else { lume_ui::text::px(16.0) })
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
            widget::Space::new().width(Length::Fill).into(),
        ];
        if !is_error && self.char_count > 0 {
            head_items.push(
                text(format!("{} characters", self.char_count))
                    .size(lume_ui::text::px(12.0))
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            );
        }
        let header = container(widget::row::with_children(head_items).align_y(Alignment::Center))
            .width(Length::Fill)
            .height(HEADER_H)
            .align_y(Alignment::Center)
            .padding([0, 21]);

        // --- body (96..360 px) ---
        let body: Element<'a, Msg> = if is_error {
            // Enforce the 96 px minimum body height (VoiceIsland.qml) while letting
            // multi-line errors expand naturally.
            widget::row::with_children(vec![
                widget::Space::new().width(0).height(EDITOR_MIN_H).into(),
                container(
                    text(self.engine.error_msg())
                        .size(lume_ui::text::px(13.0))
                        .wrapping(Wrapping::Word)
                        .align_x(Horizontal::Center)
                        .class(cosmic::style::Text::Color(look.fg_subtle))
                        .width(Length::Fill),
                )
                .width(Length::Fill)
                .padding(24)
                .align_y(Alignment::Center)
                .into(),
            ])
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
        } else {
            let fg = look.fg;
            let subtle = look.fg_subtle;
            let selection = if nevoa() { look.control.chosen_line } else { Color { a: 0.35, ..look.accent } };
            text_editor::text_editor(&self.editor)
                .id(self.editor_id.clone())
                .context_menu(false)
                .size(lume_ui::text::px(15.0))
                .padding(Padding { top: 18.0, right: 21.0, bottom: 18.0, left: 21.0 })
                .height(Length::Shrink)
                .min_height(EDITOR_MIN_H)
                .max_height(EDITOR_MAX_H)
                .wrapping(Wrapping::Word)
                .on_action(Msg::Edit)
                .key_binding(editor_key_binding)
                .style(move |_, _| text_editor::Style {
                    background: Background::Color(Color::TRANSPARENT),
                    border: Border::default(),
                    placeholder: subtle,
                    value: fg,
                    selection,
                })
                .into()
        };

        let body_wrap = container(body).width(Length::Fill);

        // --- footer (52 px) ---
        let hint: Element<'a, Msg> = if is_error {
            widget::Space::new().width(Length::Fill).into()
        } else {
            let hint_text = if has_typer {
                "Ctrl+Enter inserts · Enter copies · Esc discards"
            } else {
                "Enter copies · Shift+Enter newline · Esc discards"
            };
            text(hint_text)
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::None)
                // Elided like the QML's: on a narrow card it ran under Discard.
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .width(Length::Fill)
                .into()
        };

        let mut actions: Vec<Element<'a, Msg>> = vec![
            action_button(look, if is_error { "Close" } else { "Discard" }, None, false, 76.0, Msg::Discard),
            action_button(look, "Re-record", Some(ButtonIcon::F7("mic_fill")), false, 78.0, Msg::ReRecord),
        ];
        if !is_error {
            actions.push(action_button(
                look,
                "Copy",
                Some(ButtonIcon::F7("doc_on_doc")),
                !has_typer,
                78.0,
                Msg::Copy,
            ));
            if has_typer {
                actions.push(action_button(
                    look,
                    "Insert",
                    Some(ButtonIcon::Inline(KEYBOARD_SVG)),
                    true,
                    84.0,
                    Msg::Insert,
                ));
            }
        }

        let footer = container(
            widget::row::with_children(vec![
                hint,
                widget::Space::new().width(12).into(),
                widget::row::with_children(actions).spacing(7).align_y(Alignment::Center).into(),
            ])
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(FOOTER_H)
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, right: 18.0, bottom: 0.0, left: 21.0 });

        widget::column::with_children(vec![
            header.into(),
            full_divider(look),
            body_wrap.into(),
            full_divider(look),
            footer.into(),
        ])
        .width(Length::Fill)
        .into()
    }
}

fn editor_key_binding(key_press: text_editor::KeyPress) -> Option<Binding<Msg>> {
    match key_press.key.as_ref() {
        Key::Named(Named::Escape) => Some(Binding::Custom(Msg::Discard)),
        Key::Named(Named::Enter) => {
            if key_press.modifiers.contains(Modifiers::CTRL) {
                Some(Binding::Custom(Msg::Insert))
            } else if key_press.modifiers.contains(Modifiers::SHIFT) {
                Some(Binding::Enter)
            } else {
                Some(Binding::Custom(Msg::Copy))
            }
        }
        _ => Binding::from_key_press(key_press),
    }
}

enum ButtonIcon {
    F7(&'static str),
    Inline(&'static [u8]),
}

/// The shell's small button; today, `components/TextButton.qml`: 24 px tall,
/// radius 7, optional trailing 12 px icon, neutral or accent-filled.
fn action_button<'a>(
    look: &Look,
    label: &'static str,
    icon: Option<ButtonIcon>,
    filled: bool,
    min_width: f32,
    on_press: Msg,
) -> Element<'a, Msg> {
    if nevoa() {
        let mut b = button(label, *look).size(Size::Small).on_press(on_press);
        if filled {
            b = b.kind(Kind::Primary).strong();
        }
        return match icon {
            Some(ButtonIcon::F7(name)) => b.icon(symbol(name)),
            Some(ButtonIcon::Inline(bytes)) => b.icon(widget::icon::from_svg_bytes(bytes).symbolic(true)),
            None => b,
        }
        .view();
    }
    let fg = if filled { Color::WHITE } else { look.fg };
    let mut parts: Vec<Element<'a, Msg>> = vec![
        text(label)
            .size(lume_ui::text::px(11.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg))
            .into(),
    ];
    if let Some(ic) = icon {
        parts.push(match ic {
            ButtonIcon::F7(name) => kit::icon(name, 12.0 * F7_SCALE, fg),
            ButtonIcon::Inline(bytes) => inline_svg(bytes, 12.0, fg),
        });
    }

    // On the popups' material (F70) a neutral button is a bubble of the
    // glass, the material's veils over it under the pointer and pressed.
    let glass = !filled && look.glass.is_some();
    let (bg_active, bg_hover, bg_pressed, border_color) = if glass {
        (Color::TRANSPARENT, look.card.row_hover, look.card.row_pressed, Color::TRANSPARENT)
    } else if filled {
        let base = look.accent;
        (
            base,
            palette::over(base, Color::WHITE, 0.08),
            palette::over(base, Color::BLACK, 0.12),
            if look.dark { palette::over(base, Color::WHITE, 0.18) } else { palette::over(base, Color::BLACK, 0.12) },
        )
    } else {
        let plate = look.card.bg;
        let (a, h, p) = if look.dark {
            (
                palette::over(plate, Color::WHITE, 0.12),
                palette::over(plate, Color::WHITE, 0.18),
                palette::over(plate, Color::WHITE, 0.07),
            )
        } else {
            (
                palette::over(plate, Color::BLACK, 0.08),
                palette::over(plate, Color::BLACK, 0.14),
                palette::over(plate, Color::BLACK, 0.20),
            )
        };
        (a, h, p, look.card.edge)
    };

    let make_style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 7.0.into();
        s.border_width = if glass { 0.0 } else { 1.0 };
        s.border_color = border_color;
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };

    // 0-height strut enforces TextButton.qml's `Math.max(minWidth, content + 20)`.
    let content = widget::column::with_children(vec![
        widget::Space::new().width(min_width).height(0).into(),
        container(widget::row::with_children(parts).spacing(4).align_y(Alignment::Center))
            .padding([0, 10])
            .height(24)
            .align_y(Alignment::Center)
            .into(),
    ])
    .align_x(Alignment::Center);

    let button = widget::button::custom(content)
        .width(Length::Shrink)
        .height(24)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make_style(bg_active)),
            disabled: Box::new(move |_| make_style(bg_active)),
            hovered: Box::new(move |_, _| make_style(bg_hover)),
            pressed: Box::new(move |_, _| make_style(bg_pressed)),
        })
        .on_press(on_press);
    if glass { kit::bubble(look, 7.0, button) } else { button.into() }
}

fn full_divider<'a>(look: &Look) -> Element<'a, Msg> {
    let color = Skin::of(look).line;
    container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(color.into()),
            ..Default::default()
        })))
        .into()
}

fn inline_svg<'a>(bytes: &'static [u8], size: f32, color: Color) -> Element<'a, Msg> {
    svg(svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}
