// SPDX-License-Identifier: GPL-3.0-only
//! lume Calculator: GNOME Calculator's basic and advanced modes as a lume
//! app. The arithmetic is qalc's (libqalculate, arbitrary precision, as
//! GNOME's own engine), driven through the COSMIC community calculator's
//! wrapper (engine.rs); GNOME Calculator's settings (accuracy, angle unit,
//! thousands separator, mode) and the locale's decimal separator are
//! followed.
//!
//! - The entry is a text field that always has the focus: type, paste
//!   (Ctrl+V), Enter computes, Esc clears, Backspace erases. The keypad
//!   writes into the same field.
//! - After a result, a digit, a function or a constant starts over; an
//!   operator goes on from the result, as GNOME does.
//! - Ctrl+C with nothing selected (or the header's copy button) copies what
//!   the entry shows: the result, right after one.
//! - Ctrl+Z and Ctrl+Shift+Z (or Ctrl+Y) undo and redo, results included.
//! - `5 km to mi` converts (units.rs); no keys for it, it is typed.
//! - The history tape sits above the entry; a line puts its result back.
//! - `lume-calc <expression>` opens with it computed.

mod engine;
mod entry;
mod units;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::scrollable::{self, RelativeOffset};
use cosmic::iced::{self, Alignment, Background, Border, Color, Event as IcedEvent, Length, Padding, Size, Subscription, clipboard, event};
use cosmic::widget::{self, container, mouse_area, text_input};
use cosmic::{Element, executor};
use lume_ui::palette::Palette;
use lume_ui::shell::edge_fade::{self, edge_fade};
use lume_ui::shell::fast_wheel::fast_wheel;

use entry::Shortcut;
use engine::{Answer, Entry, Outcome, Prefs};

const APP_ID: &str = "org.lumeos.Calc";
const ENTRY_ID: &str = "lume-calc-entry";
const HISTORY_ID: &str = "lume-calc-history";
/// GNOME Calculator's window is 360 px wide (window-size); 30 more for the
/// window's lights at the header's left end, so Basic | Advanced keeps its
/// room in the window's middle.
const WIDTH: f32 = 390.0;
/// Clear and copy, side by side at the header's right end.
const HEADER_END_W: f32 = 2.0 * lume_ui::tokens::header::BUTTON + HEADER_END_GAP;
const HEADER_END_GAP: f32 = 2.0;
/// Before the modes: as much as the right end is wider than the lights'
/// side, so the modes sit in the window's middle.
const HEADER_BALANCE: f32 =
    HEADER_END_W + lume_ui::framed::WINDOW_MENU_W + lume_ui::framed::END - lume_ui::framed::LEFT - lume_ui::framed::LIGHTS_SLOT;
/// The heights with a plain 40 header, plus the framed header's extra, so
/// the history, display and keypad keep their room.
const HEIGHT_BASIC: f32 = 560.0 + lume_ui::framed::EXTRA_H;
const HEIGHT_ADVANCED: f32 = 716.0 + lume_ui::framed::EXTRA_H;
const PAD: f32 = 12.0;
const GAP: f32 = 6.0;
const KEY_H: f32 = 46.0;

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let prefs = Prefs::read();
    // `lume-calc 12×(3+4)`: opens with that expression computed.
    let expression = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let height = if prefs.advanced { HEIGHT_ADVANCED } else { HEIGHT_BASIC };
    let settings = Settings::default().size(Size::new(WIDTH, height)).size_limits(
        iced::Limits::NONE.min_width(WIDTH).min_height(HEIGHT_BASIC - 120.0),
    );
    cosmic::app::run::<App>(lume_ui::settings(settings), (prefs, expression))
}

/// What a keypad key does.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Key_ {
    /// Starts a new expression after a result (digits, functions, constants).
    Start(&'static str),
    /// Goes on from a result (binary and postfix operators).
    Continue(&'static str),
    Point,
    /// ( or ), whichever fits (GNOME's "( )" key).
    Paren,
    Negate,
    Back,
    Clear,
    Equals,
}

/// How a key looks.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    Digit,
    Operator,
    Function,
    Equals,
}

struct Pad {
    label: &'static str,
    key: Key_,
    role: Role,
}

const fn k(label: &'static str, key: Key_, role: Role) -> Pad {
    Pad { label, key, role }
}

/// The basic keypad on GNOME Calculator's grid: its digits, operators, C,
/// mod, %, ( ) and the two-row = are where the hand knows them. Its
/// superscript, subscript, variable and function-menu keys give way to xʸ,
/// √, ± and ⌫ (in GNOME, ⌫ is inside the entry).
fn basic_rows() -> Vec<Vec<Pad>> {
    use Key_::{Back, Clear, Continue, Negate, Paren, Point, Start};
    use Role::{Digit, Operator};
    vec![
        vec![
            k("C", Clear, Operator),
            k("xʸ", Continue("^"), Operator),
            k("√", Start("√("), Operator),
            k("÷", Continue("÷"), Operator),
            k("mod", Continue(" mod "), Operator),
        ],
        vec![
            k("7", Start("7"), Digit),
            k("8", Start("8"), Digit),
            k("9", Start("9"), Digit),
            k("×", Continue("×"), Operator),
            k("%", Continue("%"), Operator),
        ],
        vec![
            k("4", Start("4"), Digit),
            k("5", Start("5"), Digit),
            k("6", Start("6"), Digit),
            k("−", Continue("−"), Operator),
            k("( )", Paren, Operator),
        ],
        vec![
            k("1", Start("1"), Digit),
            k("2", Start("2"), Digit),
            k("3", Start("3"), Digit),
            k("+", Continue("+"), Operator),
            // Two rows tall: the last row has no fifth key.
            k("=", Key_::Equals, Role::Equals),
        ],
        vec![
            k("0", Start("0"), Digit),
            k("", Point, Operator),
            k("±", Negate, Operator),
            k("⌫", Back, Operator),
        ],
    ]
}

/// The advanced mode's functions, above the basic keypad.
fn advanced_rows() -> Vec<Vec<Pad>> {
    use Key_::{Continue, Start};
    use Role::Function;
    vec![
        vec![
            k("sin", Start("sin("), Function),
            k("cos", Start("cos("), Function),
            k("tan", Start("tan("), Function),
            k("ln", Start("ln("), Function),
            k("log", Start("log("), Function),
        ],
        vec![
            k("sin⁻¹", Start("asin("), Function),
            k("cos⁻¹", Start("acos("), Function),
            k("tan⁻¹", Start("atan("), Function),
            k("π", Start("π"), Function),
            k("e", Start("e"), Function),
        ],
        vec![
            k("x²", Continue("^2"), Function),
            k("x⁻¹", Continue("^−1"), Function),
            k("n!", Continue("!"), Function),
            k("|x|", Start("abs("), Function),
            k("eˣ", Start("exp("), Function),
        ],
    ]
}

/// Whether the ( ) key closes: something is open and complete so far.
fn closes(expression: &str) -> bool {
    let open = expression.matches('(').count() > expression.matches(')').count();
    open && expression.trim_end().ends_with(|c: char| c.is_alphanumeric() || ")!%".contains(c))
}

/// What ⌫ leaves: a function the keypad wrote (`sin(`, ` mod `) goes whole.
fn erased(expression: &str) -> &str {
    if let Some(rest) = expression.strip_suffix(" mod ") {
        return rest;
    }
    if let Some(rest) = expression.strip_suffix('(') {
        let name = rest.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '√');
        return name;
    }
    let mut chars = expression.chars();
    chars.next_back();
    chars.as_str()
}

#[derive(Debug, Clone)]
enum Message {
    Look(Palette),
    Input(String),
    Press(Key_),
    Evaluate,
    Evaluated(u64, String, Outcome),
    /// The history has more above, below.
    Scrolled(bool, bool),
    Copy,
    Pick(usize),
    ClearHistory,
    Advanced(bool),
    /// Esc anywhere.
    Escape,
    /// A character typed while the entry had lost the focus.
    Typed(String),
    Shortcut(Shortcut),
    /// A press on the header's empty part: moves the window.
    Drag,
    /// The window's traffic lights (`lume_ui::lights`): the pointer over
    /// them, the window's focus, a light pressed.
    Lights(lume_ui::lights::Event),
    /// The `⌄` at the header's right end: the compositor's window menu.
    WindowMenu,
    /// A double-click on the header: maximized ↔ not.
    ToggleMaximize,
}

/// What undo goes back to.
#[derive(Debug, Clone, Default, PartialEq)]
struct Step {
    expression: String,
    fresh: bool,
    last: Option<Answer>,
}

const UNDO_MAX: usize = 200;

#[derive(Default)]
struct Undo {
    now: Step,
    before: Vec<Step>,
    after: Vec<Step>,
}

impl Undo {
    fn record(&mut self, step: Step) {
        if step.expression == self.now.expression {
            self.now = step;
            return;
        }
        self.before.push(std::mem::replace(&mut self.now, step));
        if self.before.len() > UNDO_MAX {
            self.before.remove(0);
        }
        self.after.clear();
    }

    fn back(&mut self) -> Option<Step> {
        let step = self.before.pop()?;
        self.after.push(std::mem::replace(&mut self.now, step));
        Some(self.now.clone())
    }

    fn forward(&mut self) -> Option<Step> {
        let step = self.after.pop()?;
        self.before.push(std::mem::replace(&mut self.now, step));
        Some(self.now.clone())
    }
}

/// The window's one colour, header to keypad: the header bar's.
fn ground() -> Color {
    cosmic::theme::active().cosmic().bg_color().into()
}

struct App {
    core: Core,
    look: Palette,
    /// The traffic lights' state: the window's focus, the pointer on them.
    lights: lume_ui::lights::State,
    prefs: Prefs,
    advanced: bool,
    expression: String,
    /// The entry shows the last result: a digit starts over.
    fresh: bool,
    /// The result the expression started from, to go on from its exact value.
    last: Option<Answer>,
    undo: Undo,
    error: Option<String>,
    history: Vec<Entry>,
    /// The history is scrolled: lines hidden above, below.
    hidden: (bool, bool),
    /// Go to the newest line as soon as the list is laid out (it opened, or
    /// it grew).
    follow: bool,
    /// Bumped per evaluation: a late answer for an older one is dropped.
    epoch: u64,
    busy: bool,
}

impl App {
    fn entry_id() -> widget::Id {
        widget::Id::new(ENTRY_ID)
    }

    fn focus() -> Task<Message> {
        Task::batch([widget::text_input::focus(Self::entry_id()), widget::text_input::move_cursor_to_end(Self::entry_id())])
    }

    /// After any edit: an answer still on its way is for something else, and
    /// the last result only counts while the expression starts with it.
    fn edited(&mut self) {
        self.fresh = false;
        self.error = None;
        self.busy = false;
        self.epoch += 1;
        if self.last.as_ref().is_some_and(|last| !self.expression.starts_with(last.shown.as_str())) {
            self.last = None;
        }
        self.record();
    }

    fn record(&mut self) {
        self.undo.record(Step { expression: self.expression.clone(), fresh: self.fresh, last: self.last.clone() });
    }

    fn press(&mut self, key: Key_) -> Task<Message> {
        match key {
            Key_::Start(s) => {
                if self.fresh {
                    self.expression.clear();
                }
                self.expression.push_str(s);
            }
            Key_::Continue(s) => self.expression.push_str(s),
            Key_::Point => {
                if self.fresh {
                    self.expression = "0".into();
                }
                self.expression.push(self.prefs.point());
            }
            Key_::Negate => {
                // The engine's rule (the trailing number changes sign) reads
                // '-' as the sign; here it is '−'.
                let mut calc = cosmic_ext_calculator::app::operations::Calculator::new();
                calc.expression = self.expression.replace('−', "-");
                calc.toggle_sign();
                self.expression = self.normalize(&calc.expression);
            }
            Key_::Paren => {
                if self.fresh {
                    self.expression.clear();
                }
                self.expression.push(if closes(&self.expression) { ')' } else { '(' });
            }
            Key_::Back => self.expression.truncate(erased(&self.expression).len()),
            Key_::Clear => self.expression.clear(),
            Key_::Equals => return self.evaluate(),
        }
        self.edited();
        Self::focus()
    }

    fn evaluate(&mut self) -> Task<Message> {
        let expression = self.expression.trim().to_string();
        if expression.is_empty() || self.fresh {
            return Self::focus();
        }
        self.epoch += 1;
        self.busy = true;
        let epoch = self.epoch;
        let prefs = self.prefs.clone();
        let last = self.last.clone();
        cosmic::task::future(async move {
            let asked = expression.clone();
            let outcome = tokio::task::spawn_blocking(move || engine::evaluate(&asked, last.as_ref(), &prefs))
                .await
                .unwrap_or_else(|_| Outcome::Error("Can't calculate this".into()));
            Message::Evaluated(epoch, expression, outcome)
        })
    }

    /// The text typed into the entry, in the calculator's own signs.
    fn normalize(&self, input: &str) -> String {
        let point = self.prefs.point();
        let input: String = input
            .chars()
            .map(|c| match c {
                '*' => '×',
                '/' => '÷',
                '-' => '−',
                '.' | ',' => point,
                c => c,
            })
            .collect();
        units::slashes(&input)
    }

    fn header(&self) -> Element<'_, Message> {
        let modes = lume_ui::segmented(vec![
            ("Basic", !self.advanced, Message::Advanced(false)),
            ("Advanced", self.advanced, Message::Advanced(true)),
        ]);
        let center = container(modes).center_x(Length::Fill).center_y(Length::Fill);
        // The lights take the left end: clear sits by copy, both about the
        // results, its slot kept while there is nothing to clear.
        let clear: Element<'_, Message> = if self.history.is_empty() {
            lume_ui::header_slot()
        } else {
            lume_ui::header_button(lume_ui::icons::trash(), false, Message::ClearHistory)
        };
        let end = widget::row::with_children(vec![
            clear,
            lume_ui::header_button(lume_ui::icons::copy(), false, Message::Copy),
        ])
        .spacing(HEADER_END_GAP)
        .align_y(Alignment::Center);
        lume_ui::header_bar_framed(
            lume_ui::lights::view(self.lights, self.look.dark, Message::Lights),
            widget::Space::new().width(HEADER_BALANCE).into(),
            center.into(),
            end.into(),
            lume_ui::lights::window_menu_button(self.look.dark, Message::WindowMenu),
            Message::Drag,
            Message::ToggleMaximize,
        )
    }

    fn history_view(&self) -> Element<'_, Message> {
        let look = self.look;
        let rows = self.history.iter().enumerate().map(|(i, entry)| {
            let line = widget::column::with_children(vec![
                lume_ui::text::body(entry.expression.as_str())
                    .class(cosmic::theme::Text::Color(look.fg_subtle))
                    .width(Length::Fill)
                    .align_x(Alignment::End)
                    .into(),
                lume_ui::text::emphasized(format!("= {}", entry.result), lume_ui::text::Style::Title2).width(Length::Fill).align_x(Alignment::End).into(),
            ])
            .spacing(2);
            let row = container(line).padding([6, 10]).width(Length::Fill).class(cosmic::theme::Container::custom(
                move |_| iced::widget::container::Style {
                    border: Border { radius: lume_ui::tokens::RADIUS_SELECTION.into(), ..Default::default() },
                    ..Default::default()
                },
            ));
            mouse_area(row).on_press(Message::Pick(i)).interaction(cosmic::iced::mouse::Interaction::Pointer).into()
        });
        let column = widget::column::with_children(rows.collect::<Vec<_>>()).spacing(2).width(Length::Fill);
        let column = container(column).height(Length::Shrink).align_bottom(Length::Shrink);
        let list = fast_wheel(column)
            .id(widget::Id::new(HISTORY_ID))
            .on_scroll(|view| Message::Scrolled(view.can_scroll_up(), view.can_scroll_down()))
            .height(Length::Fill)
            .width(Length::Fill);
        let (above, below) = self.hidden;
        edge_fade(list, ground(), above, below, edge_fade::DEFAULT_HEIGHT)
    }

    fn display(&self) -> Element<'_, Message> {
        let look = self.look;
        let entry = widget::text_input::text_input("0", self.expression.as_str())
            .id(Self::entry_id())
            .on_input(Message::Input)
            .on_submit(|_| Message::Evaluate)
            .size(30)
            .padding([8, 10])
            .style(entry_style(look))
            .width(Length::Fill);
        let entry = entry::entry(entry, self.expression.as_str(), Message::Shortcut);
        let status: Element<'_, Message> = match &self.error {
            Some(error) => lume_ui::text::body(error.as_str()).class(cosmic::theme::Text::Color(look.danger)).into(),
            None if self.busy => lume_ui::text::body("…").class(cosmic::theme::Text::Color(look.fg_subtle)).into(),
            None => lume_ui::text::body(" ").into(),
        };
        widget::column::with_children(vec![
            entry,
            container(status).padding([0, 12]).width(Length::Fill).align_x(Alignment::End).into(),
        ])
        .spacing(4)
        .into()
    }

    fn key_view(&self, pad: &Pad) -> Element<'_, Message> {
        let look = self.look;
        let point = self.prefs.point().to_string();
        let label = if pad.key == Key_::Point { point } else { pad.label.to_string() };
        // A digit or an operator in Title 1 (SF Pro Display); a word (sin, eˣ) in Title 3.
        let style = if label.chars().count() > 1 { lume_ui::text::Style::Title3 } else { lume_ui::text::Style::Title1 };
        let height = if pad.role == Role::Equals { 2.0 * KEY_H + GAP } else { KEY_H };
        let role = pad.role;
        let face = lume_ui::text::text(label, style).width(Length::Fill).height(Length::Fill).align_x(Alignment::Center).align_y(Alignment::Center);
        widget::button::custom(face)
            .on_press(Message::Press(pad.key))
            .width(Length::Fill)
            .height(height)
            .padding(0)
            .class(cosmic::theme::Button::Custom {
                active: Box::new(move |_, _| key_style(&look, role, 0)),
                disabled: Box::new(move |_| key_style(&look, role, 0)),
                hovered: Box::new(move |_, _| key_style(&look, role, 1)),
                pressed: Box::new(move |_, _| key_style(&look, role, 2)),
            })
            .into()
    }

    fn keypad(&self) -> Element<'_, Message> {
        let mut rows = Vec::new();
        if self.advanced {
            rows.extend(advanced_rows());
        }
        rows.extend(basic_rows());
        // Five columns rather than rows: = is two rows tall.
        let columns = (0..5).map(|i| {
            let keys = rows.iter().filter_map(|row| row.get(i)).map(|pad| self.key_view(pad)).collect::<Vec<_>>();
            widget::column::with_children(keys).spacing(GAP).width(Length::Fill).into()
        });
        widget::row::with_children(columns.collect::<Vec<Element<'_, Message>>>()).spacing(GAP).width(Length::Fill).into()
    }
}

/// The entry: flat on the window, as GNOME's; the caret shows the focus.
fn entry_style(look: Palette) -> cosmic::theme::TextInput {
    let face = move |_: &cosmic::Theme| text_input::Appearance {
        background: Background::Color(Color::TRANSPARENT),
        border_radius: lume_ui::tokens::RADIUS_CTL.into(),
        border_offset: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        label_color: look.fg,
        placeholder_color: look.fg_subtle,
        selected_text_color: look.fg,
        icon_color: Some(look.fg),
        text_color: Some(look.fg),
        selected_fill: look.selection,
    };
    cosmic::theme::TextInput::Custom {
        active: Box::new(face),
        error: Box::new(face),
        hovered: Box::new(face),
        focused: Box::new(face),
        disabled: Box::new(face),
    }
}

/// `over` at `amount` on `base`, opaque.
fn mix(base: Color, over: Color, amount: f32) -> Color {
    let at = |b: f32, o: f32| b + (o - b) * amount;
    Color { r: at(base.r, over.r), g: at(base.g, over.g), b: at(base.b, over.b), a: base.a }
}

/// A keypad key: a pill. Digits stand out from operators and functions, as
/// in GNOME (text colour at 17 % and 8 % on the window); = is the accent.
/// `state`: 0 rest, 1 hover, 2 pressed.
fn key_style(look: &Palette, role: Role, state: u8) -> cosmic::widget::button::Style {
    let pick = |rest: f32, hover: f32, pressed: f32| match state {
        1 => hover,
        2 => pressed,
        _ => rest,
    };
    let (bg, fg) = match role {
        Role::Digit => (mix(ground(), look.fg, pick(0.17, 0.22, 0.30)), look.fg),
        Role::Operator | Role::Function => (mix(ground(), look.fg, pick(0.08, 0.13, 0.21)), look.fg),
        Role::Equals => (mix(look.accent, Color::BLACK, pick(0.0, 0.1, 0.2)), look.fg_on_accent),
    };
    cosmic::widget::button::Style {
        background: Some(Background::Color(bg)),
        border_radius: (KEY_H / 2.0).into(),
        text_color: Some(fg),
        icon_color: Some(fg),
        ..Default::default()
    }
}

impl cosmic::Application for App {
    type Executor = executor::Default;
    type Flags = (Prefs, String);
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, (prefs, expression): (Prefs, String)) -> (Self, Task<Message>) {
        core.window.content_container = false;
        // The header is ours (view), with the window's frame in it: the
        // compositor leaves `org.lumeos.*` windows to the app.
        core.window.show_headerbar = false;
        let history = engine::load_history();
        let mut app = App {
            core,
            look: lume_ui::theme::current(),
            lights: lume_ui::lights::State::default(),
            advanced: prefs.advanced,
            prefs,
            expression: String::new(),
            fresh: false,
            last: None,
            undo: Undo::default(),
            error: None,
            history,
            hidden: (false, false),
            follow: true,
            epoch: 0,
            busy: false,
        };
        let given = app.normalize(expression.trim());
        let start = if given.is_empty() {
            Task::none()
        } else {
            app.expression = given;
            app.evaluate()
        };
        (app, Task::batch([Self::focus(), start]))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Look(look) => self.look = look,
            Message::Input(input) => {
                let input = self.normalize(&input);
                if self.fresh
                    && let Some(added) = input.strip_prefix(self.expression.as_str())
                    && added.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '(' || c == self.prefs.point())
                {
                    // Typing a number or a name right after a result starts over.
                    self.expression = added.to_string();
                } else {
                    self.expression = input;
                }
                self.edited();
            }
            Message::Press(key) => return self.press(key),
            Message::Evaluate => return self.evaluate(),
            Message::Scrolled(above, below) => {
                self.hidden = (above, below);
                if self.follow && below {
                    return scrollable::snap_to(widget::Id::new(HISTORY_ID), RelativeOffset::END.into());
                }
                self.follow = false;
            }
            Message::Evaluated(epoch, expression, outcome) => {
                if epoch != self.epoch {
                    return Task::none();
                }
                self.busy = false;
                match outcome {
                    Outcome::Value(answer) => {
                        self.history.push(Entry {
                            expression,
                            result: answer.shown.clone(),
                            exact: answer.exact.clone(),
                        });
                        if self.history.len() > engine::HISTORY_MAX {
                            self.history.remove(0);
                        }
                        engine::save_history(&self.history);
                        self.expression = answer.shown.clone();
                        self.last = Some(answer);
                        self.fresh = true;
                        self.error = None;
                        self.follow = true;
                        self.record();
                    }
                    Outcome::Error(error) => self.error = Some(error),
                }
                return Self::focus();
            }
            Message::Copy => {
                let shown = self.expression.trim().to_string();
                if !shown.is_empty() {
                    return Task::batch([clipboard::write(shown), Self::focus()]);
                }
            }
            Message::Pick(i) => {
                let Some(entry) = self.history.get(i).cloned() else { return Task::none() };
                // Alone in the entry it is a result again, exact value too;
                // after an operator it is the next operand.
                if self.fresh || self.expression.is_empty() {
                    self.expression = entry.result.clone();
                    self.edited();
                    if !entry.exact.is_empty() {
                        self.last = Some(Answer { shown: entry.result, exact: entry.exact });
                    }
                    self.fresh = true;
                } else {
                    self.expression.push_str(&entry.result);
                    self.edited();
                }
                return Self::focus();
            }
            Message::ClearHistory => {
                self.history.clear();
                engine::save_history(&self.history);
                return Self::focus();
            }
            Message::Advanced(advanced) => {
                if self.advanced != advanced {
                    self.advanced = advanced;
                    self.follow = true;
                    let height = if advanced { HEIGHT_ADVANCED } else { HEIGHT_BASIC };
                    if let Some(id) = self.core.main_window_id() {
                        return Task::batch([
                            cosmic::iced::window::resize(id, Size::new(WIDTH, height)),
                            Self::focus(),
                        ]);
                    }
                }
                return Self::focus();
            }
            Message::Escape => {
                self.expression.clear();
                self.edited();
                return Self::focus();
            }
            Message::Typed(c) => {
                let input = format!("{}{}", self.expression, c);
                let _ = self.update(Message::Input(input));
                return Self::focus();
            }
            Message::Shortcut(Shortcut::CopyAll) => return self.update(Message::Copy),
            Message::Shortcut(shortcut) => {
                let step = if shortcut == Shortcut::Undo { self.undo.back() } else { self.undo.forward() };
                if let Some(step) = step {
                    self.epoch += 1;
                    self.busy = false;
                    self.error = None;
                    self.expression = step.expression;
                    self.fresh = step.fresh;
                    self.last = step.last;
                }
                return Self::focus();
            }
            Message::Drag => return self.core.drag(None),
            Message::Lights(event) => match self.lights.update(event) {
                Some(lume_ui::lights::Light::Close) => {
                    if let Some(id) = self.core.main_window_id() {
                        return cosmic::iced::window::close(id);
                    }
                }
                Some(lume_ui::lights::Light::Minimize) => {
                    self.lights.hovered = false;
                    lume_ui::lights::minimize();
                }
                Some(lume_ui::lights::Light::Zoom) => lume_ui::lights::zoom(),
                None => {}
            },
            Message::WindowMenu => lume_ui::lights::window_menu(),
            Message::ToggleMaximize => {
                if let Some(id) = self.core.main_window_id() {
                    return cosmic::iced::window::toggle_maximize(id);
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let look = self.look;
        let body = widget::column::with_children(vec![self.history_view(), self.display(), self.keypad()])
            .spacing(10)
            .padding(Padding { top: 4.0, right: PAD, bottom: PAD, left: PAD })
            .width(Length::Fill)
            .height(Length::Fill);
        let page = widget::column::with_children(vec![self.header(), body.into()]).width(Length::Fill).height(Length::Fill);
        container(page)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::theme::Container::custom(move |_| iced::widget::container::Style {
                background: Some(Background::Color(ground())),
                text_color: Some(look.fg),
                ..Default::default()
            }))
            .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            lume_ui::theme::subscription().map(Message::Look),
            event::listen_with(keys),
            lume_ui::lights::focus().map(|f| Message::Lights(lume_ui::lights::Event::Focus(f))),
        ])
    }
}

/// Esc clears wherever the focus is. The rest is for an entry that lost the
/// focus (a focused one takes every key): the key does what it would have
/// done there, and the focus goes back.
fn keys(event: IcedEvent, status: event::Status, _: iced::window::Id) -> Option<Message> {
    let IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, physical_key, modifiers, .. }) = event else {
        return None;
    };
    if key == Key::Named(Named::Escape) {
        return Some(Message::Escape);
    }
    if status == event::Status::Captured {
        return None;
    }
    match key.as_ref() {
        _ if modifiers.command() => entry::shortcut(&key, physical_key, modifiers).map(Message::Shortcut),
        Key::Named(Named::Enter) => Some(Message::Evaluate),
        Key::Named(Named::Backspace) => Some(Message::Press(Key_::Back)),
        Key::Character(c) if !modifiers.alt() => Some(Message::Typed(c.to_string())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_fit_in_the_window_middle_between_the_lights_and_the_buttons() {
        use lume_ui::framed;
        use lume_ui::tokens::header::SPACING;
        // Left of the modes: the lights' side, the balance and two gaps.
        let left = framed::LEFT + framed::LIGHTS_SLOT + SPACING + HEADER_BALANCE + SPACING;
        // Right of them: clear and copy, the `⌄` and its end, and two gaps.
        let right = SPACING + HEADER_END_W + SPACING + framed::WINDOW_MENU_W + framed::END;
        let room = WIDTH - left - right;
        // Basic | Advanced was 149 wide on the VM3 photo; room to spare for
        // a wider face.
        assert!(room >= 170.0, "room for the modes: {room}");
        assert!((left - right).abs() < 0.5, "the modes sit {} off the window's middle", (left - right) / 2.0);
    }

    #[test]
    fn the_paren_key() {
        for open in ["", "5+", "sin(", "(1+2)", "(1+"] {
            assert!(!closes(open), "{open}");
        }
        for close in ["(1", "sin(30", "((1+2)", "(5!", "(π"] {
            assert!(closes(close), "{close}");
        }
    }

    #[test]
    fn undo_and_redo() {
        let step = |e: &str| Step { expression: e.into(), ..Default::default() };
        let mut undo = Undo::default();
        assert_eq!(undo.back(), None);
        for e in ["1", "1+", "1+", "1+2"] {
            undo.record(step(e));
        }
        assert_eq!(undo.back(), Some(step("1+")));
        assert_eq!(undo.back(), Some(step("1")));
        assert_eq!(undo.forward(), Some(step("1+")));
        undo.record(step("1+3"));
        assert_eq!(undo.forward(), None);
        assert_eq!(undo.back(), Some(step("1+")));
        assert_eq!(undo.back(), Some(step("1")));
        assert_eq!(undo.back(), Some(step("")));
        assert_eq!(undo.back(), None);
    }

    #[test]
    fn the_erase_key() {
        for (before, after) in [("12", "1"), ("2+sin(", "2+"), ("√(", ""), ("7 mod ", "7"), ("2×(", "2×"), ("", "")] {
            assert_eq!(erased(before), after);
        }
    }
}
