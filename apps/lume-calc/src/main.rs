// SPDX-License-Identifier: GPL-3.0-only
//! lume Calculator: macOS Tahoe's Calculator, basic and scientific, as a lume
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
//! - The expression a result came from stays above it, smaller. The history is
//!   a column at the right, off until asked for; a line puts its result back.
//! - `lume-calc <expression>` opens with it computed.

mod engine;
mod entry;
mod nevoa;
mod plate;
mod units;

use std::cell::RefCell;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit, LineHeight};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::scrollable::{self, RelativeOffset};
use cosmic::iced::{self, Alignment, Background, Color, Event as IcedEvent, Length, Padding, Size, Subscription, clipboard, event};
use cosmic::widget::{self, container, text_input};
use cosmic::{Element, executor};
use lume_ui::lights::Resize;
use lume_ui::palette::Palette;
use lume_ui::shell::edge_fade::{self, edge_fade};
use lume_ui::shell::fast_wheel::fast_wheel;
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text;
use lume_ui::{framed, glass, unified};

use entry::Shortcut;
use engine::{Answer, Entry, Outcome, Prefs};

const APP_ID: &str = "org.lumeos.Calc";
const ENTRY_ID: &str = "lume-calc-entry";
const HISTORY_ID: &str = "lume-calc-history";
/// A key is a circle 65 across, 10 from the next and 15 from the window: whole
/// physical pixels at 1.6 (104, 16 and 24), as every size here is.
const KEY: f32 = 65.0;
/// Its largest, in a window made larger.
const KEY_MAX: f32 = 90.0;
const KEY_MIN: f32 = 25.0;
/// The shortest window: its keys are this large.
const KEY_LOW: f32 = 40.0;
const GAP: f32 = 10.0;
const PAD: f32 = 15.0;
const ROWS: usize = 5;
const BASIC_COLS: usize = 4;
const SCIENTIFIC_COLS: usize = 8;
/// The display between the toolbar and the keys: what was computed (or an
/// error), then the figures.
const DISPLAY_TOP: f32 = 8.0;
const LINE_H: f32 = 25.0;
const FIGURES_H: f32 = 65.0;
const DISPLAY_H: f32 = DISPLAY_TOP + LINE_H + FIGURES_H + 10.0;
/// The figures' sizes: the largest that fits, then the field scrolls.
const FIGURES: [f32; 4] = [52.0, 42.0, 34.0, 28.0];
/// The display's text, in from the keys' edges.
const TEXT_IN: f32 = 5.0;
const HEIGHT: f32 = framed::STRIP_H + DISPLAY_H + keys_across(ROWS, KEY) + PAD;
const HISTORY_W: f32 = 240.0;
/// How long a size may take from the compositor's answer to the window.
const SIZE_PATIENCE: std::time::Duration = std::time::Duration::from_millis(300);

/// `n` keys of `d` and the gaps between them.
const fn keys_across(n: usize, d: f32) -> f32 {
    n as f32 * d + (n as f32 - 1.0) * GAP
}

const fn cols(scientific: bool) -> usize {
    if scientific { SCIENTIFIC_COLS } else { BASIC_COLS }
}

/// The window's width in a mode, with the history or not.
fn width(scientific: bool, history: bool) -> f32 {
    let keys = keys_across(cols(scientific), KEY) + 2.0 * PAD;
    let keys = if nevoa::on() { keys.max(nevoa::least_width()) } else { keys };
    keys + if history { HISTORY_W } else { 0.0 }
}

/// The window's height as it opens, and its least, in the look in use.
fn height() -> f32 {
    if nevoa::on() { nevoa::window_height() } else { HEIGHT }
}

fn min_height() -> f32 {
    if nevoa::on() { nevoa::least_height() } else { HEIGHT - ROWS as f32 * (KEY - KEY_LOW) }
}

/// A key's diameter where the keys have `room`: in the window's own size,
/// [`KEY`]; they grow and shrink with it.
fn key_size(room: Size, cols: usize) -> f32 {
    let fit = |room: f32, n: usize| (room - (n as f32 - 1.0) * GAP) / n as f32;
    let d = fit(room.width, cols).min(fit(room.height, ROWS)).clamp(KEY_MIN, KEY_MAX);
    // Steps of 5: whole physical pixels at 1.6 and at every quarter.
    if (d - KEY).abs() < 0.5 { KEY } else { (d / 5.0).floor() * 5.0 }
}

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let prefs = Prefs::read();
    // `lume-calc 12×(3+4)`: opens with that expression computed.
    let expression = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    // First what sets the size of the letters: the window's width counts them.
    let settings = lume_ui::settings(Settings::default());
    let settings = settings
        .size(Size::new(width(prefs.advanced, false), height()))
        .size_limits(iced::Limits::NONE.min_width(width(false, false)).min_height(min_height()));
    lume_ui::sidebar::init(APP_ID);
    cosmic::app::run::<App>(settings, (prefs, expression))
}

/// What a keypad key does.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Key_ {
    /// Starts a new expression after a result (digits, functions, constants).
    Start(&'static str),
    /// Goes on from a result (binary and postfix operators).
    Continue(&'static str),
    Point,
    Negate,
    Back,
    Clear,
    Equals,
}

/// How a key looks.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    Digit,
    /// ⌫, AC, %.
    Tool,
    Operator,
    Function,
}

struct Pad {
    label: &'static str,
    key: Key_,
    role: Role,
}

const fn k(label: &'static str, key: Key_, role: Role) -> Pad {
    Pad { label, key, role }
}

/// The basic keys, macOS's. Four to a row.
const BASIC: [Pad; BASIC_COLS * ROWS] = {
    use Key_::{Back, Clear, Continue, Equals, Negate, Point, Start};
    use Role::{Digit, Operator, Tool};
    [
        k("⌫", Back, Tool),
        k("AC", Clear, Tool),
        k("%", Continue("%"), Tool),
        k("÷", Continue("÷"), Operator),
        k("7", Start("7"), Digit),
        k("8", Start("8"), Digit),
        k("9", Start("9"), Digit),
        k("×", Continue("×"), Operator),
        k("4", Start("4"), Digit),
        k("5", Start("5"), Digit),
        k("6", Start("6"), Digit),
        k("−", Continue("−"), Operator),
        k("1", Start("1"), Digit),
        k("2", Start("2"), Digit),
        k("3", Start("3"), Digit),
        k("+", Continue("+"), Operator),
        k("±", Negate, Digit),
        k("0", Start("0"), Digit),
        // The locale's separator.
        k("", Point, Digit),
        k("=", Equals, Operator),
    ]
};

/// The scientific mode's functions, left of the basic keys. Four to a row.
const FUNCTIONS: [Pad; (SCIENTIFIC_COLS - BASIC_COLS) * ROWS] = {
    use Key_::{Continue, Start};
    use Role::Function;
    [
        k("(", Start("("), Function),
        k(")", Continue(")"), Function),
        k("mod", Continue(" mod "), Function),
        k("n!", Continue("!"), Function),
        k("x²", Continue("^2"), Function),
        k("xʸ", Continue("^"), Function),
        k("x⁻¹", Continue("^−1"), Function),
        k("eˣ", Start("exp("), Function),
        k("√", Start("√("), Function),
        k("|x|", Start("abs("), Function),
        k("ln", Start("ln("), Function),
        k("log", Start("log("), Function),
        k("sin", Start("sin("), Function),
        k("cos", Start("cos("), Function),
        k("tan", Start("tan("), Function),
        k("π", Start("π"), Function),
        k("sin⁻¹", Start("asin("), Function),
        k("cos⁻¹", Start("acos("), Function),
        k("tan⁻¹", Start("atan("), Function),
        k("e", Start("e"), Function),
    ]
};

/// The calculator's colours, on light and on dark (approved 21/12).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Colors {
    ground: Color,
    fg: Color,
    subtle: Color,
    danger: Color,
    digit: plate::Shades,
    tool: plate::Shades,
    operator: plate::Shades,
    function: plate::Shades,
    /// The mode raised on its track.
    chip: Color,
}

impl Colors {
    fn new(dark: bool) -> Colors {
        let c = |rgb: u32| Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
        let s = |rest, hover, pressed| [c(rest), c(hover), c(pressed)];
        let bar = unified::Colors::new(dark);
        if dark {
            Colors {
                ground: bar.strip,
                fg: bar.title,
                subtle: lume_ui::palette::DARK_FG_SUBTLE,
                danger: c(0xFF6A5F),
                digit: s(0x343741, 0x3D404B, 0x5B5F6D),
                tool: s(0x565A67, 0x606472, 0x7F8494),
                operator: s(0xFF9F0A, 0xFFA820, 0xFFC565),
                function: s(0x24272F, 0x2D3039, 0x494D59),
                chip: c(0x3B3F4B),
            }
        } else {
            Colors {
                ground: bar.strip,
                fg: bar.title,
                subtle: lume_ui::palette::LIGHT_FG_SUBTLE,
                danger: c(0xC9291F),
                digit: s(0xFFFFFF, 0xF0F2F6, 0xD3D7DF),
                tool: s(0xD5D9E1, 0xCBD0D9, 0xB1B7C3),
                operator: s(0xFF9500, 0xF68E00, 0xD97B00),
                function: s(0xE7EAF0, 0xDEE2E9, 0xC6CBD6),
                chip: Color::WHITE,
            }
        }
    }

    fn shades(&self, role: Role) -> plate::Shades {
        match role {
            Role::Digit => self.digit,
            Role::Tool => self.tool,
            Role::Operator => self.operator,
            Role::Function => self.function,
        }
    }

    /// `fg` at `a` on the ground.
    fn ink(&self, a: f32) -> Color {
        lume_ui::palette::over(self.ground, self.fg, a)
    }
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
    /// The space bar, with the keyboard on that key: it stays there.
    Space(Key_),
    Evaluate,
    Evaluated(u64, String, Outcome),
    /// The history has more above, below.
    Scrolled(bool, bool),
    Copy,
    Pick(usize),
    ClearHistory,
    /// The history's column, shown or not.
    ToggleHistory,
    /// A window has this size now.
    Sized(iced::window::Id, Size),
    /// The window is there: before it is, nothing in it takes the keyboard.
    Opened(iced::window::Id),
    /// What the compositor said to this ask for a size.
    Resized(u64, Resize),
    /// The compositor put the window in full screen, or took it out.
    Fullscreen(bool),
    /// The size of this ask had the time to come.
    SizeLate(u64),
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
    asked: String,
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

struct App {
    core: Core,
    look: Palette,
    /// The traffic lights' state: the window's focus, the pointer on them.
    lights: lume_ui::lights::State,
    prefs: Prefs,
    advanced: bool,
    expression: String,
    /// What the field has in hand: the expression as of the last view, and
    /// what was typed since. The keys of one frame all go into it, whatever
    /// the first of them changed (`typed`).
    field: RefCell<String>,
    /// The entry shows the last result: a digit starts over.
    fresh: bool,
    /// What gave the result shown (`fresh`).
    asked: String,
    /// The result the expression started from, to go on from its exact value.
    last: Option<Answer>,
    undo: Undo,
    error: Option<String>,
    history: Vec<Entry>,
    history_open: bool,
    /// The history is scrolled: lines hidden above, below.
    hidden: (bool, bool),
    /// Go to the newest line as soon as the list is laid out (it opened, or
    /// it grew).
    follow: bool,
    /// Bumped per evaluation: a late answer for an older one is dropped.
    epoch: u64,
    busy: bool,
    /// The last thing done was by a key with the keyboard on it: it is not
    /// taken back to the entry.
    on_key: bool,
    size: Size,
    /// What is drawn: the mode and the history asked for, once the window has
    /// the size for them.
    drawn: (bool, bool),
    /// The size asked for and not here yet: one at a time.
    asked_size: Option<Size>,
    /// Bumped with each size asked for.
    asks: u64,
    glass: glass::Look,
}

impl App {
    fn entry_id() -> widget::Id {
        widget::Id::new(ENTRY_ID)
    }

    fn focus() -> Task<Message> {
        Task::batch([widget::text_input::focus(Self::entry_id()), widget::text_input::move_cursor_to_end(Self::entry_id())])
    }

    /// After a key: the entry has the keyboard, unless it is on the key.
    fn back(&self) -> Task<Message> {
        if self.on_key { widget::text_input::move_cursor_to_end(Self::entry_id()) } else { Self::focus() }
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

    /// A new expression after a result. What it was started from is over, even
    /// where the two read the same: a 2 typed after 1,9999999999, shown as 2,
    /// is 2.
    fn start_over(&mut self, with: &str) {
        self.expression = with.to_string();
        self.last = None;
    }

    fn record(&mut self) {
        self.undo.record(Step { expression: self.expression.clone(), fresh: self.fresh, last: self.last.clone(), asked: self.asked.clone() });
    }

    fn press(&mut self, key: Key_) -> Task<Message> {
        match key {
            Key_::Start(s) => {
                if self.fresh {
                    self.start_over("");
                }
                self.expression.push_str(s);
            }
            Key_::Continue(s) => self.expression.push_str(s),
            Key_::Point => {
                if self.fresh {
                    self.start_over("0");
                }
                self.expression.push(self.prefs.point());
            }
            Key_::Negate => {
                if let Some(result) = self.last.as_ref().filter(|last| last.shown == self.expression) {
                    // A result as it stands: all of it, not what is shown.
                    let Some(negated) = result.negated() else { return self.back() };
                    self.expression = negated.shown.clone();
                    self.last = Some(negated);
                } else {
                    self.expression = engine::toggle_sign(&self.expression);
                }
            }
            Key_::Back => self.expression.truncate(erased(&self.expression).len()),
            Key_::Clear => self.expression.clear(),
            Key_::Equals => return self.evaluate(),
        }
        self.edited();
        self.back()
    }

    fn evaluate(&mut self) -> Task<Message> {
        let expression = self.expression.trim().to_string();
        // Enter held down on a slow one: its answer is on the way.
        if expression.is_empty() || self.fresh || self.busy {
            return self.back();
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

    /// What `input`, which the field has now, makes of the expression. Undo
    /// and a digit in one frame: the digit went into what was there before
    /// the undo; it is its end that counts.
    fn typed(&self, input: String) -> String {
        let had = self.field.replace(input.clone());
        if had == self.expression {
            return input;
        }
        if let Some(added) = input.strip_prefix(had.as_str()) {
            return format!("{}{added}", self.expression);
        }
        if let Some(erased) = had.strip_prefix(input.as_str()) {
            let kept = self.expression.chars().count().saturating_sub(erased.chars().count());
            return self.expression.chars().take(kept).collect();
        }
        input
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

    fn colors(&self) -> Colors {
        Colors::new(self.look.dark)
    }

    /// The history's width, when it is shown and the window has the room.
    fn history_w(&self) -> f32 {
        if self.drawn.1 && self.size.width - HISTORY_W >= width(false, false) - 1.0 { HISTORY_W } else { 0.0 }
    }

    fn key_size(&self) -> f32 {
        let room = Size::new(
            self.size.width - self.history_w() - 2.0 * PAD,
            self.size.height - framed::STRIP_H - DISPLAY_H - PAD,
        );
        key_size(room, cols(self.drawn.0))
    }

    /// The size the mode and the history take, the window as tall as it is.
    fn wanted_size(&self) -> Size {
        Size::new(width(self.advanced, self.history_open), self.size.height)
    }

    /// Asks for the window the mode and the history take; they are drawn once
    /// it is there, or stays as it was. While one size is on its way another
    /// waits for it: they cannot pass each other.
    fn fit_window(&mut self) -> Task<Message> {
        if self.asked_size.is_some() {
            return Self::focus();
        }
        let to = self.wanted_size();
        if (to.width - self.size.width).abs() < 1.0 || self.core.window.is_maximized {
            self.settle();
            return Self::focus();
        }
        self.asked_size = Some(to);
        self.asks += 1;
        let ask = self.asks;
        let asked = cosmic::task::future(async move {
            let answer = tokio::task::spawn_blocking(move || lume_ui::lights::resize(to.width, to.height)).await;
            Message::Resized(ask, answer.unwrap_or(Resize::Kept))
        });
        Task::batch([asked, Self::focus()])
    }

    /// The size asked for came, or will not: on to what is wanted by now.
    fn size_came(&mut self) -> Task<Message> {
        match self.asked_size.take() {
            Some(asked) if asked.width != self.wanted_size().width => self.fit_window(),
            _ => {
                self.settle();
                Task::none()
            }
        }
    }

    fn settle(&mut self) {
        if self.drawn != (self.advanced, self.history_open) {
            self.drawn = (self.advanced, self.history_open);
            self.follow = true;
        }
    }

    fn capsule(&self, icon: Symbol, on: bool, message: Message) -> Element<'_, Message> {
        let look = self.glass;
        let icon = symbol(icon, 14.0, text::WEIGHT_ROW).class(cosmic::theme::Text::Color(look.fg));
        glass::capsule(glass::toggle_button(icon, on, Some(message), look), look).into()
    }

    /// The window menu's `⌄`, at the window's right end.
    fn window_menu(&self) -> Element<'_, Message> {
        lume_ui::lights::window_menu_button(self.look.dark, Message::WindowMenu)
    }

    /// An empty part of it moves the window.
    fn strip<'a>(&self, content: impl Into<Element<'a, Message>>, left: f32) -> Element<'a, Message> {
        let content = container(content)
            .padding(Padding { left, right: framed::END, ..Default::default() })
            .width(Length::Fill)
            .height(framed::STRIP_H)
            .align_y(Alignment::Center);
        unified::strip(content, Message::Drag, Message::ToggleMaximize)
    }

    fn toolbar(&self) -> Element<'_, Message> {
        let colors = self.colors();
        let mode = |label: &'static str, on: bool, advanced: bool| {
            let style = text::Style::Control;
            let ink = if on { colors.fg } else { colors.subtle };
            let label_w = text::width(label, style.font_emphasized(), style.size()).ceil();
            plate::segment(text::styled(label, style, on), label_w + 20.0, ink, Message::Advanced(advanced))
        };
        let modes = plate::segmented(
            vec![mode("Basic", !self.advanced, false), mode("Scientific", self.advanced, true)],
            usize::from(self.advanced),
            plate::Track { well: colors.ink(0.065), chip: colors.chip, dark: self.look.dark },
        );
        // The `⌄` goes to the history's end when it is shown; the clock stays.
        let menu = if self.history_w() > 0.0 {
            widget::Space::new().width(framed::WINDOW_MENU_W).into()
        } else {
            self.window_menu()
        };
        let ends = widget::row::with_children(vec![
            lume_ui::lights::view(self.lights, self.look.dark, Message::Lights),
            widget::Space::new().width(Length::Fill).into(),
            self.capsule(sym::CLOCK, self.history_open, Message::ToggleHistory),
            menu,
        ])
        .spacing(lume_ui::tokens::header::SPACING)
        .align_y(Alignment::Center);
        let ends = self.strip(ends, framed::LEFT);
        let modes = container(modes).center_x(Length::Fill).center_y(framed::STRIP_H);
        iced::widget::stack![ends, modes].into()
    }

    fn history_view(&self) -> Element<'_, Message> {
        let colors = self.colors();
        let ground = colors.ink(0.03);
        let clear = if self.history.is_empty() {
            widget::Space::new().into()
        } else {
            self.capsule(sym::TRASH, false, Message::ClearHistory)
        };
        let bar = widget::row::with_children(vec![
            text::headline("History").class(cosmic::theme::Text::Color(colors.fg)).into(),
            widget::Space::new().width(Length::Fill).into(),
            clear,
            self.window_menu(),
        ])
        .spacing(lume_ui::tokens::header::SPACING)
        .align_y(Alignment::Center);
        let list: Element<'_, Message> = if self.history.is_empty() {
            let none = text::body("No History").class(cosmic::theme::Text::Color(colors.subtle));
            container(none).center(Length::Fill).into()
        } else {
            self.tape(colors, ground)
        };
        let column = widget::column::with_children(vec![self.strip(bar, 20.0), list]).width(Length::Fill).height(Length::Fill);
        let column = container(column).width(HISTORY_W).height(Length::Fill).class(cosmic::theme::Container::custom(move |_| {
            iced::widget::container::Style { background: Some(Background::Color(ground)), ..Default::default() }
        }));
        iced::widget::stack![column, plate::rule(colors.ink(0.12))].width(HISTORY_W).into()
    }

    fn tape(&self, colors: Colors, ground: Color) -> Element<'_, Message> {
        let line = |s: String, style, color| {
            text::text(s, style)
                .class(cosmic::theme::Text::Color(color))
                .wrapping(iced::widget::text::Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .width(Length::Fill)
                .align_x(Alignment::End)
                .into()
        };
        let rows = self.history.iter().enumerate().map(|(i, entry)| {
            let lines = widget::column::with_children(vec![
                line(entry.expression.clone(), text::Style::Body, colors.subtle),
                line(entry.result.clone(), text::Style::Title2, colors.fg),
            ]);
            widget::button::custom(lines)
                .on_press(Message::Pick(i))
                .padding([7.5, 10.0])
                .width(Length::Fill)
                .class(flat(colors.ink(0.08), colors.ink(0.14), lume_ui::tokens::RADIUS_CTL))
                .into()
        });
        self.tape_of(rows.collect(), ground)
    }

    /// The history's `rows`, scrolled, over `ground`.
    fn tape_of<'a>(&self, rows: Vec<Element<'a, Message>>, ground: Color) -> Element<'a, Message> {
        let column = widget::column::with_children(rows)
            .padding(Padding { top: 0.0, right: 10.0, bottom: 10.0, left: 10.0 })
            .width(Length::Fill);
        // The newest at the bottom, by the keys, from the first line on.
        let list = fast_wheel(column)
            .id(widget::Id::new(HISTORY_ID))
            .on_scroll(|view| Message::Scrolled(view.can_scroll_up(), view.can_scroll_down()))
            .width(Length::Fill);
        let list = container(list).height(Length::Fill).align_y(Alignment::End);
        let (above, below) = self.hidden;
        edge_fade(list, ground, above, below, edge_fade::DEFAULT_HEIGHT)
    }

    /// The figures' size: the largest of [`FIGURES`] that `room` holds.
    fn figures_size(&self, room: f32) -> f32 {
        let widest = text::width(&self.expression, text::figures(), text::px(FIGURES[0]));
        let fits = |size: &&f32| widest * **size / FIGURES[0] <= room;
        let size = text::px(*FIGURES.iter().find(fits).unwrap_or(&FIGURES[FIGURES.len() - 1]));
        if nevoa::on() { size.min(nevoa::FIGURES_MAX) } else { size }
    }

    /// The entry, in `room`, its caret in `caret`.
    fn field_view(&self, room: f32, caret: Color) -> Element<'_, Message> {
        self.field.replace(self.expression.clone());
        let fg = if nevoa::on() { self.look.fg } else { self.colors().fg };
        let field = widget::text_input::text_input("0", self.expression.as_str())
            .id(Self::entry_id())
            .on_input(Message::Input)
            .on_submit(|_| Message::Evaluate)
            .font(text::figures())
            .size(self.figures_size(room))
            .line_height(LineHeight::Absolute(FIGURES_H.into()))
            .align_right()
            .steady_caret()
            .caret_color(caret)
            .caret_gap(if nevoa::on() { nevoa::CARET_GAP } else { 0.0 })
            .padding(0)
            .style(entry_style(self.look, fg))
            .width(Length::Fill);
        entry::entry(field, self.expression.as_str(), Message::Shortcut)
    }

    fn display(&self, room: f32) -> Element<'_, Message> {
        let colors = self.colors();
        let field = self.field_view(room, colors.operator[0]);

        let (above, ink) = match &self.error {
            Some(error) => (error.as_str(), colors.danger),
            None if self.busy => ("…", colors.subtle),
            None if self.fresh => (self.asked.as_str(), colors.subtle),
            None => ("", colors.subtle),
        };
        let above = text::title3(above)
            .class(cosmic::theme::Text::Color(ink))
            .wrapping(iced::widget::text::Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .width(Length::Fill)
            .align_x(Alignment::End);
        let mut line: Vec<Element<'_, Message>> = Vec::new();
        if !self.expression.is_empty() {
            let icon = symbol(sym::DOC_ON_DOC, 13.0, text::WEIGHT_ROW).class(cosmic::theme::Text::Color(colors.subtle));
            line.push(
                widget::button::custom(container(icon).center(Length::Fill))
                    .on_press(Message::Copy)
                    .width(LINE_H)
                    .height(LINE_H)
                    .padding(0)
                    .class(flat(colors.ink(0.08), colors.ink(0.16), LINE_H / 2.0))
                    .into(),
            );
        }
        if self.drawn.0 {
            let unit = if self.prefs.degrees { "Deg" } else { "Rad" };
            line.push(text::emphasized(unit, text::Style::Subheadline).class(cosmic::theme::Text::Color(colors.subtle)).into());
        }
        line.push(above.into());
        let line = widget::row::with_children(line).spacing(6).height(LINE_H).align_y(Alignment::Center);
        widget::column::with_children(vec![line.into(), field])
            .padding(Padding { top: DISPLAY_TOP, right: TEXT_IN, bottom: 0.0, left: TEXT_IN })
            .height(DISPLAY_H)
            .width(Length::Fill)
            .into()
    }

    fn key_view(&self, pad: &Pad, d: f32, colors: &Colors) -> Element<'_, Message> {
        let ink = if pad.role == Role::Operator { Color::WHITE } else { colors.fg };
        let label: Element<'_, Message> = match pad.key {
            Key_::Back => symbol(sym::DELETE_LEFT, 22.0, text::WEIGHT_ROW).into(),
            Key_::Point => text::text(self.prefs.point().to_string(), text::Style::KeyDigit).into(),
            _ => {
                let style = match pad.role {
                    Role::Digit => text::Style::KeyDigit,
                    Role::Tool => text::Style::KeyTool,
                    Role::Operator => text::Style::KeySign,
                    Role::Function => text::Style::KeyName,
                };
                text::text(pad.label, style).wrapping(iced::widget::text::Wrapping::None).into()
            }
        };
        let button = widget::button::custom(container(label).center(Length::Fill))
            .on_press(Message::Press(pad.key))
            .width(d)
            .height(d)
            .padding(0)
            .class(plate::face(ink));
        plate::key(button, colors.shades(pad.role), plate::Relief::raised(self.look.dark))
    }

    fn keypad(&self, d: f32) -> Element<'_, Message> {
        let colors = self.colors();
        let rows = (0..ROWS).map(|row| {
            let functions = FUNCTIONS.chunks(SCIENTIFIC_COLS - BASIC_COLS).nth(row).filter(|_| self.drawn.0);
            let basic = BASIC.chunks(BASIC_COLS).nth(row);
            let keys = functions.into_iter().chain(basic).flatten().map(|pad| self.key_view(pad, d, &colors));
            widget::row::with_children(keys.collect::<Vec<_>>()).spacing(GAP).into()
        });
        widget::column::with_children(rows.collect::<Vec<_>>()).spacing(GAP).into()
    }
}

/// The toolbar's capsules, their material read once for each theme.
fn capsules(dark: bool) -> glass::Look {
    glass::Look::new(dark, glass::Material::current())
}

/// A plate that shows under the pointer and deepens under a press.
fn flat(hover: Color, pressed: Color, radius: f32) -> cosmic::theme::Button {
    let style = move |fill: Option<Color>| cosmic::widget::button::Style {
        background: fill.map(Background::Color),
        border_radius: radius.into(),
        ..Default::default()
    };
    cosmic::theme::Button::Custom {
        active: Box::new(move |_, _| style(None)),
        disabled: Box::new(move |_| style(None)),
        hovered: Box::new(move |_, _| style(Some(hover))),
        pressed: Box::new(move |_, _| style(Some(pressed))),
    }
}

/// The entry: flat on the window, as GNOME's; the caret shows the focus.
fn entry_style(look: Palette, fg: Color) -> cosmic::theme::TextInput {
    let face = move |_: &cosmic::Theme| text_input::Appearance {
        background: Background::Color(Color::TRANSPARENT),
        border_radius: lume_ui::tokens::RADIUS_CTL.into(),
        border_offset: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        label_color: fg,
        placeholder_color: fg,
        selected_text_color: fg,
        icon_color: Some(fg),
        text_color: Some(fg),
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
        lume_ui::shell::window::own_frame(&mut core.window);
        let history = engine::load_history();
        let look = lume_ui::theme::current();
        let mut app = App {
            core,
            look,
            lights: lume_ui::lights::State::default(),
            advanced: prefs.advanced,
            size: Size::new(width(prefs.advanced, false), height()),
            drawn: (prefs.advanced, false),
            asked_size: None,
            asks: 0,
            glass: capsules(look.dark),
            history_open: false,
            prefs,
            expression: String::new(),
            field: RefCell::default(),
            fresh: false,
            asked: String::new(),
            last: None,
            undo: Undo::default(),
            error: None,
            history,
            hidden: (false, false),
            follow: true,
            epoch: 0,
            busy: false,
            on_key: false,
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
        match &message {
            Message::Space(_) => self.on_key = true,
            Message::Press(_)
            | Message::Input(_)
            | Message::Typed(_)
            | Message::Evaluate
            | Message::Escape
            | Message::Shortcut(_)
            | Message::Pick(_)
            | Message::ClearHistory
            | Message::Copy
            | Message::ToggleHistory
            | Message::Advanced(_) => self.on_key = false,
            _ => {}
        }
        match message {
            Message::Look(look) => {
                self.glass = capsules(look.dark);
                self.look = look;
                lume_ui::sidebar::reload();
            }
            Message::Fullscreen(on) => lume_ui::sidebar::set_fullscreen(on),
            Message::Opened(id) => {
                if self.core.main_window_id() == Some(id) {
                    return Self::focus();
                }
            }
            Message::Sized(id, size) => {
                // The field's menu is a window, too.
                if self.core.main_window_id() != Some(id) {
                    return Task::none();
                }
                self.size = size;
                if self.asked_size.is_some_and(|asked| (asked.width - size.width).abs() < 1.0) {
                    return self.size_came();
                }
            }
            Message::Input(input) => {
                let input = self.typed(input);
                let input = self.normalize(&input);
                if self.fresh
                    && let Some(added) = input.strip_prefix(self.expression.as_str())
                    && added.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '(' || c == self.prefs.point())
                {
                    // Typing a number or a name right after a result starts over.
                    let added = added.to_string();
                    self.start_over(&added);
                } else if input == self.expression {
                    // The same number written over the result is that number;
                    // a sign after it written over itself is no change to it.
                    self.last.take_if(|last| last.shown == input);
                } else {
                    self.expression = input;
                }
                self.edited();
            }
            Message::Press(key) | Message::Space(key) => return self.press(key),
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
                        self.asked = expression.clone();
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
                return self.back();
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
                    self.error = None;
                    self.busy = false;
                    self.epoch += 1;
                    self.last = None;
                    if !entry.exact.is_empty() {
                        self.last = Some(Answer { shown: entry.result, exact: entry.exact });
                    }
                    self.fresh = true;
                    self.asked = entry.expression;
                    // One step, as a result is: undo comes back to all of it.
                    self.record();
                } else {
                    self.expression.push_str(&entry.result);
                    self.edited();
                }
                return Self::focus();
            }
            Message::ClearHistory => {
                self.history.clear();
                self.hidden = (false, false);
                engine::save_history(&self.history);
                return Self::focus();
            }
            Message::ToggleHistory => {
                self.history_open = !self.history_open;
                return Task::batch([self.fit_window(), Self::focus()]);
            }
            Message::Resized(ask, answer) => {
                let Some(to) = self.asked_size.filter(|_| ask == self.asks) else { return Task::none() };
                let itself = match (answer, self.core.main_window_id()) {
                    (Resize::Kept, _) => return self.size_came(),
                    (Resize::Elsewhere, Some(id)) => iced::window::resize(id, to),
                    _ => Task::none(),
                };
                // `Sized` tells of it; a limit may leave it another size.
                let late = cosmic::task::future(async move {
                    tokio::time::sleep(SIZE_PATIENCE).await;
                    Message::SizeLate(ask)
                });
                return Task::batch([itself, late]);
            }
            Message::SizeLate(ask) => {
                if ask == self.asks && self.asked_size.is_some() {
                    return self.size_came();
                }
            }
            Message::Advanced(advanced) => {
                if self.advanced != advanced {
                    self.advanced = advanced;
                    return Task::batch([self.fit_window(), Self::focus()]);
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
                *self.field.borrow_mut() = self.expression.clone();
                let _ = self.update(Message::Input(input));
                return Self::focus();
            }
            Message::Shortcut(Shortcut::CopyAll) => return self.update(Message::Copy),
            Message::Shortcut(Shortcut::Clear) => return self.update(Message::Escape),
            Message::Shortcut(shortcut) => {
                let step = if shortcut == Shortcut::Undo { self.undo.back() } else { self.undo.forward() };
                if let Some(step) = step {
                    self.epoch += 1;
                    self.busy = false;
                    self.error = None;
                    self.expression = step.expression;
                    self.fresh = step.fresh;
                    self.last = step.last;
                    self.asked = step.asked;
                }
                return Self::focus();
            }
            // A press on the bar takes the keyboard from the entry.
            Message::Drag => return Task::batch([self.core.drag(None), Self::focus()]),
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
            Message::WindowMenu => return lume_ui::shell::window::menu(self.core.main_window_id()),
            Message::ToggleMaximize => {
                if let Some(id) = self.core.main_window_id() {
                    return cosmic::iced::window::toggle_maximize(id);
                }
            }
        }
        Task::none()
    }

    fn style(&self) -> Option<iced::theme::Style> {
        // In the new look the bar, which may be clear, and the page paint all
        // of the window.
        nevoa::on().then_some(iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    fn view(&self) -> Element<'_, Message> {
        if nevoa::on() {
            return self.nevoa();
        }
        let colors = self.colors();
        let d = self.key_size();
        let keys_w = keys_across(cols(self.drawn.0), d);
        // The display is as wide as the keys, both in the middle of a larger window.
        let body = widget::column::with_children(vec![self.display(keys_w - 2.0 * TEXT_IN), self.keypad(d)]).width(keys_w);
        let body = container(body).center(Length::Fill);
        let body = body.padding(Padding { bottom: PAD, ..Default::default() });
        let mut page = vec![widget::column::with_children(vec![self.toolbar(), body.into()]).width(Length::Fill).into()];
        if self.history_w() > 0.0 {
            page.push(self.history_view());
        }
        container(widget::row::with_children(page))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::theme::Container::custom(move |_| iced::widget::container::Style {
                background: Some(Background::Color(colors.ground)),
                text_color: Some(colors.fg),
                icon_color: Some(colors.fg),
                ..Default::default()
            }))
            .into()
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            lume_ui::theme::subscription().map(Message::Look),
            event::listen_with(keys),
            event::listen_with(|event, _, id| match event {
                IcedEvent::Window(iced::window::Event::Opened { .. }) => Some(Message::Opened(id)),
                IcedEvent::Window(iced::window::Event::Resized(size)) => Some(Message::Sized(id, size)),
                _ => lume_ui::sidebar::fullscreen_event(&event).map(Message::Fullscreen),
            }),
            lume_ui::lights::focus().map(|f| Message::Lights(lume_ui::lights::Event::Focus(f))),
        ])
    }
}

/// For an entry that lost the focus (a focused one takes every key): the key does what it would have
/// done there, and the focus goes back.
fn keys(event: IcedEvent, status: event::Status, _: iced::window::Id) -> Option<Message> {
    let IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, physical_key, modifiers, .. }) = event else {
        return None;
    };
    if status == event::Status::Captured {
        return None;
    }
    match key.as_ref() {
        _ if modifiers.command() => entry::shortcut(&key, physical_key, modifiers).map(Message::Shortcut),
        Key::Named(Named::Escape) => Some(Message::Escape),
        Key::Named(Named::Enter) => Some(Message::Evaluate),
        Key::Named(Named::Backspace) => Some(Message::Press(Key_::Back)),
        Key::Character(c) if !modifiers.alt() => Some(Message::Typed(c.to_string())),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_window_is_the_keys_and_the_display() {
        // The sizes of the approved preview, whole physical pixels at 1.6.
        let keys = |scientific| keys_across(cols(scientific), KEY) + 2.0 * PAD;
        assert_eq!((keys(false), keys(true), HISTORY_W), (320.0, 620.0, 240.0));
        assert_eq!(HEIGHT, 540.0);
        // In the new look the letters of its bar may ask for more.
        let bar = if nevoa::on() { nevoa::least_width() } else { 0.0 };
        assert_eq!((width(false, false), width(true, false)), (320.0_f32.max(bar), 620.0_f32.max(bar)));
        assert_eq!(width(true, true), width(true, false) + 240.0);
        for v in [KEY, GAP, PAD, HEIGHT, keys(false), keys(true), HISTORY_W] {
            assert_eq!((v * 1.6).fract(), 0.0, "{v}");
        }
    }

    #[test]
    fn keys_follow_the_window() {
        let room = |w: f32, h: f32| Size::new(w - 2.0 * PAD, h - framed::STRIP_H - DISPLAY_H - PAD);
        assert_eq!(key_size(room(320.0, HEIGHT), BASIC_COLS), KEY);
        assert_eq!(key_size(room(620.0, HEIGHT), SCIENTIFIC_COLS), KEY);
        // A larger window: as large as both sides allow, no more than KEY_MAX.
        assert_eq!(key_size(room(2400.0, HEIGHT), BASIC_COLS), KEY);
        assert_eq!(key_size(room(2400.0, 1350.0), SCIENTIFIC_COLS), KEY_MAX);
        // A narrower one than the functions take: smaller, all in it.
        let d = key_size(room(480.0, HEIGHT), SCIENTIFIC_COLS);
        assert!(d < KEY && keys_across(SCIENTIFIC_COLS, d) <= 450.0);
    }

    #[test]
    fn every_key_once() {
        let keys: Vec<Key_> = FUNCTIONS.iter().chain(&BASIC).map(|p| p.key).collect();
        for (i, k) in keys.iter().enumerate() {
            assert!(!keys[i + 1..].contains(k), "{k:?}");
        }
    }

    pub(crate) fn app() -> App {
        let prefs = Prefs { decimals: 9, degrees: true, grouping: false, advanced: false, decimal_comma: true };
        let mut app = <App as cosmic::Application>::init(Core::default(), (prefs, String::new())).0;
        app.history.clear();
        app
    }

    fn tell(app: &mut App, message: Message) {
        let _ = cosmic::Application::update(app, message);
    }

    /// The space bar on a key does what a press of it does, and leaves the
    /// keyboard there; anything else gives it back to the entry.
    #[test]
    fn the_keyboard_stays_on_a_key_only_for_the_space_bar() {
        let mut app = app();
        tell(&mut app, Message::Space(Key_::Start("7")));
        tell(&mut app, Message::Space(Key_::Continue("×")));
        assert_eq!((app.expression.as_str(), app.on_key), ("7×", true));
        for message in [Message::Press(Key_::Start("8")), Message::Typed("9".into()), Message::Evaluate, Message::Escape] {
            tell(&mut app, Message::Space(Key_::Start("7")));
            assert!(app.on_key);
            let what = format!("{message:?}");
            tell(&mut app, message);
            assert!(!app.on_key, "{what}");
        }
        // The answer to a key's = finds the keyboard where it was.
        tell(&mut app, Message::Space(Key_::Start("7")));
        tell(&mut app, Message::Space(Key_::Equals));
        let epoch = app.epoch;
        tell(&mut app, Message::Evaluated(epoch, "7".into(), Outcome::Error("No".into())));
        assert!(app.on_key && app.error.is_some());
        tell(&mut app, Message::Space(Key_::Equals));
        let epoch = app.epoch;
        tell(&mut app, Message::Evaluated(epoch, "7×4".into(), Outcome::Value(Answer { shown: "28".into(), exact: "28".into() })));
        assert_eq!((app.expression.as_str(), app.fresh, app.on_key), ("28", true, true));
        // Pressed again it has nothing new to work out.
        tell(&mut app, Message::Space(Key_::Equals));
        assert_eq!((app.expression.as_str(), app.history.len(), app.on_key), ("28", 1, true));
    }

    #[test]
    fn undo_comes_back_to_a_result_of_the_history() {
        let mut app = app();
        app.history.push(Entry { expression: "1÷3".into(), result: "0,333333333".into(), exact: "1/3".into() });
        app.asked = "2+2".into();
        tell(&mut app, Message::Pick(0));
        tell(&mut app, Message::Press(Key_::Continue("×")));
        assert!(!app.fresh);
        tell(&mut app, Message::Shortcut(Shortcut::Undo));
        assert_eq!((app.expression.as_str(), app.asked.as_str(), app.fresh), ("0,333333333", "1÷3", true));
        assert_eq!(app.last.as_ref().unwrap().exact, "1/3");
        tell(&mut app, Message::Shortcut(Shortcut::Undo));
        assert_eq!(app.expression, "");
    }

    #[test]
    fn keys_of_one_frame_come_one_after_the_other() {
        let mut app = app();
        // The field has 1234 in hand all along: no view between the keys.
        let frame = |app: &mut App, text: &str| {
            app.expression = text.into();
            app.field.replace(text.into());
        };
        for e in ["123", "1234"] {
            app.expression = e.into();
            app.record();
        }
        frame(&mut app, "1234");
        tell(&mut app, Message::Shortcut(Shortcut::Undo));
        tell(&mut app, Message::Input("12349".into()));
        tell(&mut app, Message::Input("12349*".into()));
        tell(&mut app, Message::Input("12349*8".into()));
        assert_eq!(app.expression, "1239×8");
        tell(&mut app, Message::Input("12349*".into()));
        assert_eq!(app.expression, "1239×");
        frame(&mut app, "77");
        tell(&mut app, Message::Shortcut(Shortcut::Clear));
        tell(&mut app, Message::Input("775".into()));
        assert_eq!(app.expression, "5");
        // As ever with a view between them, in the middle too.
        frame(&mut app, "12");
        tell(&mut app, Message::Input("132".into()));
        assert_eq!(app.expression, "132");
    }

    #[test]
    fn a_number_typed_after_a_result_is_the_number_typed() {
        let result = || {
            let mut app = app();
            app.expression = "2".into();
            app.field.replace("2".into());
            app.fresh = true;
            app.last = Some(Answer { shown: "2".into(), exact: "1,9999999999".into() });
            app
        };
        // Going on from it: all of it.
        let mut on = result();
        tell(&mut on, Message::Press(Key_::Continue("×")));
        assert_eq!(on.last.as_ref().unwrap().exact, "1,9999999999");
        // Started over with what looks the same, by key, typed or over a selection.
        for message in [Message::Press(Key_::Start("2")), Message::Input("22".into()), Message::Input("2".into())] {
            let mut app = result();
            tell(&mut app, message);
            assert_eq!((app.expression.as_str(), &app.last), ("2", &None));
            tell(&mut app, Message::Press(Key_::Continue("×")));
            assert_eq!(app.last, None);
        }
    }

    #[test]
    fn a_sign_written_over_itself_changes_nothing() {
        let new = app;
        let mut app = new();
        app.expression = "0,333333333−".into();
        app.field.replace("0,333333333−".into());
        app.last = Some(Answer { shown: "0,333333333".into(), exact: "1/3".into() });
        tell(&mut app, Message::Input("0,333333333-".into()));
        assert_eq!((app.expression.as_str(), app.last.as_ref().unwrap().exact.as_str()), ("0,333333333−", "1/3"));
        // All of a result is a number written anew, also after ± twice.
        let mut app = new();
        app.expression = "2".into();
        app.fresh = true;
        app.last = Some(Answer { shown: "2".into(), exact: "1,9999999999".into() });
        tell(&mut app, Message::Press(Key_::Negate));
        tell(&mut app, Message::Press(Key_::Negate));
        assert_eq!((app.expression.as_str(), app.last.as_ref().unwrap().exact.as_str()), ("2", "1,9999999999"));
        app.field.replace("2".into());
        tell(&mut app, Message::Input("2".into()));
        assert_eq!((app.expression.as_str(), &app.last), ("2", &None));
    }

    #[test]
    fn the_sign_key() {
        let exact = |app: &App| app.last.as_ref().map(|last| last.exact.clone());
        let new = app;
        let mut app = new();
        app.history.push(Entry { expression: "1÷3".into(), result: "0,333333333".into(), exact: "1/3".into() });
        tell(&mut app, Message::Pick(0));
        tell(&mut app, Message::Press(Key_::Negate));
        assert_eq!((app.expression.as_str(), exact(&app).as_deref()), ("−0,333333333", Some("−(1/3)")));
        // Undone it is the result, done again its opposite.
        tell(&mut app, Message::Shortcut(Shortcut::Undo));
        assert_eq!((app.expression.as_str(), exact(&app).as_deref(), app.fresh), ("0,333333333", Some("1/3"), true));
        tell(&mut app, Message::Shortcut(Shortcut::Redo));
        assert_eq!((app.expression.as_str(), exact(&app).as_deref()), ("−0,333333333", Some("−(1/3)")));
        tell(&mut app, Message::Press(Key_::Negate));
        assert_eq!((app.expression.as_str(), exact(&app).as_deref()), ("0,333333333", Some("1/3")));
        // Of the number being typed, the result before it stays.
        for key in [Key_::Continue("×"), Key_::Start("3"), Key_::Negate] {
            tell(&mut app, Message::Press(key));
        }
        assert_eq!((app.expression.as_str(), exact(&app).as_deref()), ("0,333333333×−3", Some("1/3")));
        // What could not be computed: the error goes.
        app.error = Some("Can't divide by zero".into());
        tell(&mut app, Message::Press(Key_::Negate));
        assert_eq!((app.expression.as_str(), &app.error), ("0,333333333×3", &None));
        // A result of 0 has none, and is still a result.
        let mut app = new();
        app.expression = "0".into();
        app.fresh = true;
        app.last = Some(Answer { shown: "0".into(), exact: "0".into() });
        tell(&mut app, Message::Press(Key_::Negate));
        assert_eq!((app.expression.as_str(), exact(&app).as_deref(), app.fresh), ("0", Some("0"), true));
        // Typed, it is the start of −0,5.
        let mut app = new();
        for key in [Key_::Start("0"), Key_::Negate, Key_::Point, Key_::Start("5")] {
            tell(&mut app, Message::Press(key));
        }
        assert_eq!(app.expression, "−0,5");
    }

    /// Keys pressed one by one, = answered by the engine.
    fn keys(app: &mut App, keys: &[Key_]) {
        for &key in keys {
            tell(app, Message::Press(key));
            if key == Key_::Equals && app.busy {
                let outcome = engine::evaluate(&app.expression, app.last.as_ref(), &app.prefs);
                let error = match outcome {
                    Outcome::Value(answer) => {
                        // As `Evaluated` does, without the history's file.
                        app.asked = std::mem::replace(&mut app.expression, answer.shown.clone());
                        app.last = Some(answer);
                        app.fresh = true;
                        app.record();
                        None
                    }
                    Outcome::Error(error) => Some(error),
                };
                app.busy = false;
                app.error = error;
            }
        }
    }

    #[tokio::test]
    #[ignore = "needs qalc"]
    async fn the_sign_key_with_qalc() {
        use Key_::{Clear, Continue as C, Equals, Negate, Start as S};
        let gives = |all: &[&[Key_]], want: &str| {
            let mut app = app();
            all.iter().for_each(|k| keys(&mut app, k));
            assert_eq!((app.expression.as_str(), &app.error), (want, &None), "{all:?}");
        };
        let third: &[Key_] = &[S("1"), C("÷"), S("3"), Equals];
        let times: &[Key_] = &[C("×"), S("3"), Equals];
        gives(&[third, &[Negate], times], "−1");
        gives(&[third, &[Negate, Negate], times], "1");
        gives(&[third, &[Negate, Equals], times], "−1");
        // While typing, after the result too.
        gives(&[third, &[C("×"), S("3"), Negate, Equals]], "−1");
        gives(&[&[S("7"), C("−"), S("2"), Negate, Equals]], "9");
        // 0 stays 0; typed, it may be the start of −0,5.
        gives(&[&[S("5"), C("−"), S("5"), Equals, Negate]], "0");
        gives(&[&[S("0"), Negate, Key_::Point, S("5"), C("×"), S("2"), Equals]], "−1");
        // On what could not be computed: the error goes, the expression stays to be mended.
        let mut app = app();
        keys(&mut app, &[S("1"), C("÷"), S("0"), Equals]);
        assert!(app.error.is_some());
        keys(&mut app, &[Negate]);
        assert_eq!((app.expression.as_str(), &app.error), ("1÷−0", &None));
        keys(&mut app, &[Equals]);
        assert!(app.error.is_some());
        keys(&mut app, &[Clear]);
        keys(&mut app, third);
        keys(&mut app, &[C("÷"), S("0"), Equals]);
        assert!(app.error.is_some());
        keys(&mut app, &[Negate]);
        assert_eq!((app.expression.as_str(), &app.error), ("0,333333333÷−0", &None));
    }

    #[tokio::test]
    async fn enter_again_waits_for_the_answer() {
        let mut app = app();
        app.expression = "99999999!".into();
        tell(&mut app, Message::Evaluate);
        let asked = app.epoch;
        tell(&mut app, Message::Evaluate);
        tell(&mut app, Message::Press(Key_::Equals));
        assert_eq!((app.epoch, app.busy), (asked, true));
        // Another expression is another question.
        tell(&mut app, Message::Press(Key_::Back));
        tell(&mut app, Message::Evaluate);
        assert!(app.busy && app.epoch > asked);
    }

    /// The window in the middle of a change is a test's to size: without its
    /// id `Sized` is nobody's.
    fn sized(app: &mut App, width: f32) {
        app.size.width = width;
        if app.asked_size.is_some_and(|asked| asked.width == width) {
            let _ = app.size_came();
        }
    }

    #[tokio::test]
    async fn a_mode_and_back_leaves_the_window_as_it_was() {
        let mut app = app();
        tell(&mut app, Message::Advanced(true));
        assert_eq!(app.asked_size.unwrap().width, 620.0);
        // Back before the window came: drawn as it is, one ask at a time.
        tell(&mut app, Message::Advanced(false));
        assert_eq!((app.asks, app.drawn), (1, (false, false)));
        sized(&mut app, 620.0);
        assert_eq!((app.asks, app.asked_size.unwrap().width), (2, 320.0));
        sized(&mut app, 320.0);
        assert_eq!((app.asked_size, app.drawn), (None, (false, false)));
    }

    #[tokio::test]
    async fn two_changes_at_once_come_one_after_the_other() {
        let mut app = app();
        tell(&mut app, Message::Advanced(true));
        tell(&mut app, Message::ToggleHistory);
        sized(&mut app, 620.0);
        // Not drawn half way.
        assert_eq!((app.asked_size.unwrap().width, app.drawn), (860.0, (false, false)));
        // What is left of the first ask is of no more use.
        tell(&mut app, Message::SizeLate(1));
        tell(&mut app, Message::Resized(1, Resize::Kept));
        assert_eq!(app.asked_size.unwrap().width, 860.0);
        sized(&mut app, 860.0);
        assert_eq!((app.asked_size, app.drawn), (None, (true, true)));
        // A window that stays as it is has the mode all the same.
        tell(&mut app, Message::Advanced(false));
        tell(&mut app, Message::Resized(3, Resize::Kept));
        assert_eq!((app.asked_size, app.drawn), (None, (false, true)));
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
