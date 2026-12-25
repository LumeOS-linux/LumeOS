//! The calculator in the new look (the set `nevoa` of the tokens): a bar with
//! the window's buttons at its right end, the modes in it, and keys that are
//! rounded rectangles as wide and as tall as the window leaves them. What it
//! does is main.rs's; here is only how it is drawn, and [`on`], the one place
//! that asks which look it is. In `hoje` nothing of this is called.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Padding, Size};
use cosmic::widget::{self, container};
use lume_ui::palette::{Palette, accent_text, contrast, mix, over};
use lume_ui::shell::button::{self, Kind, Look};
use lume_ui::shell::focus;
use lume_ui::shell::segmented::segmented;
use lume_ui::shell::stop::{chosen, stop};
use lume_ui::shell::window;
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::{self, Style};
use lume_ui::{sidebar, tokens};

use crate::{App, BASIC, BASIC_COLS, DISPLAY_H, DISPLAY_TOP, FIGURES_H, FUNCTIONS, HISTORY_W, Key_, LINE_H, Message, PAD, Pad, ROWS, Role, SCIENTIFIC_COLS, TEXT_IN, cols, plate};

/// Whether this is the look in use.
pub fn on() -> bool {
    tokens::now().nevoa()
}

const GAP: f32 = 8.0;
/// The modes in the bar, after its own room: 10 from the window's edge.
const MODES_IN: f32 = 9.0;
/// What is under the bar in the window as it opens, and in the shortest one:
/// the keys are as large whatever the bar is.
const BODY_H: f32 = 488.0;
const LEAST_BODY_H: f32 = 355.0;
const KEY_MIN: f32 = 25.0;
const KEY_MAX: f32 = 90.0;
/// A key is at most this much wider than it is tall.
const WIDEST: f32 = 1.6;
/// A key this large, or larger, has its label whole.
const WHOLE: Size = Size::new(60.0, 54.0);
/// A button by the display, and its icon.
const SMALL: f32 = 24.0;
const SMALL_ICON: f32 = 14.0;
const CLOCK: f32 = 15.0;
/// A function's name has at least this at each side of it in its key.
const NAME_IN: f32 = 6.0;
/// The history's title and its button with the window's, over the history's
/// column.
const HISTORY_HEAD_W: f32 = 230.0;
/// The contrast of a large sign, or an icon, with what is under it.
const READS: f64 = 3.0;
/// The least an error is, of its size, to be read whole.
const LEAST_ERROR: f32 = 0.8;
/// An exponent: how large, of its number, and how far up.
const EXPONENT: f32 = 0.62;
const EXPONENT_UP: f32 = 0.41;

/// The window's height as it opens.
pub fn window_height() -> f32 {
    window::height() + BODY_H
}

/// The shortest window's.
pub fn least_height() -> f32 {
    window::height() + LEAST_BODY_H
}

/// The narrowest window whose bar has the modes whole beside its buttons: of
/// use with large letters, where they take more than the keys do.
pub fn least_width() -> f32 {
    least_width_with(text::px(tokens::now().segmented.small_text))
}

/// The same with the modes' letters at `letters` px.
fn least_width_with(letters: f32) -> f32 {
    let set = tokens::now();
    let (w, t) = (&set.window, &set.segmented);
    let modes: f32 = ["Basic", "Scientific"]
        .iter()
        .map(|label| text::width(label, Style::Control.font_emphasized(), letters) + 2.0 * t.small_pad_x)
        .sum();
    (w.pad_x + MODES_IN + window::buttons_w() + w.gap + modes + t.gap + 2.0 * t.inset).ceil()
}

/// The keys' size in a window of `size` with `aside` taken by the history.
fn keys(size: Size, aside: f32, cols: usize) -> Size {
    let fit = |room: f32, n: usize| (room - (n as f32 - 1.0) * GAP) / n as f32;
    let h = fit(size.height - window::height() - DISPLAY_H - PAD, ROWS).clamp(KEY_MIN, KEY_MAX);
    let w = fit(size.width - aside - 2.0 * PAD, cols).clamp(KEY_MIN, h * WIDEST);
    Size::new(w, h)
}

/// How large the figures get: past it a `g` would not fit in their line.
pub const FIGURES_MAX: f32 = 53.0;
/// Between the figures and the caret after them.
pub const CARET_GAP: f32 = 2.0;

/// How large a label is on a key of `size`, of its own.
fn share(size: Size) -> f32 {
    (size.width / WHOLE.width).min(size.height / WHOLE.height).min(1.0)
}

/// How large the functions' names are in keys `width` wide, of their own: one
/// size for all, that of the longest where it would come too near the sides.
fn names_share(share: f32, width: f32, widest: f32) -> f32 {
    share.min((width - 2.0 * NAME_IN) / widest)
}

/// The width of the longest of the functions' names, whole. It is measured
/// once for each font and size: the keys are drawn anew with every digit.
fn widest_name() -> f32 {
    thread_local!(static KEPT: std::cell::Cell<Option<(cosmic::font::Font, f32, f32)>> = const { std::cell::Cell::new(None) });
    let style = Style::KeyName;
    let (font, size) = (style.font(), style.size());
    KEPT.with(|kept| match kept.get() {
        Some((of, at, width)) if of == font && at == size => width,
        _ => {
            let width = FUNCTIONS.iter().map(|pad| name_width(pad.label, style)).fold(0.0, f32::max);
            kept.set(Some((font, size, width)));
            width
        }
    })
}

fn name_width(label: &str, style: Style) -> f32 {
    let (base, up) = exponent(label);
    let up = if up.is_empty() { 0.0 } else { text::width(&up, style.font_emphasized(), style.size() * EXPONENT) };
    (text::width(&base, style.font(), style.size()) + up).ceil()
}

/// `x²` as `x` and `2`: the exponents are the font's letters, small and
/// raised, so that all of them are as tall.
fn exponent(label: &str) -> (String, String) {
    let plain = |c: char| {
        Some(match c {
            '²' => '2',
            'ʸ' => 'y',
            'ˣ' => 'x',
            '⁻' => '−',
            '¹' => '1',
            _ => return None,
        })
    };
    let base = label.chars().take_while(|c| plain(*c).is_none()).collect();
    (base, label.chars().filter_map(plain).collect())
}

/// The accent as it is drawn on the page and on a key: as it is where it reads
/// there, else as near to it as does. The user picks any.
fn mark(p: &Palette) -> Color {
    let c = &p.control;
    let page = p.window.page;
    let under = [Color::TRANSPARENT, c.top, c.hover, c.pressed, c.row_on, c.row_on_hover, c.row_on_pressed].map(|plate| over(page, plate, plate.a));
    let ink = accent_text(p.accent, p.dark);
    (0..=10).map(|i| mix(ink, p.fg, i as f32 / 10.0)).find(|ink| under.iter().all(|u| contrast(*ink, *u) >= READS)).unwrap_or(p.fg)
}

/// A key's plate and what is written on it. Flat: at rest a digit's is the
/// lightest and a function's is darker, an operator is its sign's colour, and
/// pressed they are all as dark.
fn face(role: Role, key: Key_, p: &Palette) -> (plate::Raised, Color) {
    let set = tokens::now();
    let c = &p.control;
    let flat = button::raised(set, p, [c.top, c.base]);
    let radius = set.sheet.card_radius;
    match role {
        Role::Operator if key == Key_::Equals => {
            let l = Look::new(Kind::Primary, p);
            (plate::Raised { rest: l.rest, hover: l.hover, pressed: l.pressed, relief: flat, radius }, l.ink)
        }
        Role::Digit | Role::Operator => {
            let l = Look::new(Kind::Neutral, p);
            let ink = if role == Role::Operator { mark(p) } else { p.fg };
            (plate::Raised { rest: l.rest, hover: l.hover, pressed: l.pressed, relief: flat, radius }, ink)
        }
        Role::Tool | Role::Function => {
            (plate::Raised { rest: [c.hover; 2], hover: [c.row_on; 2], pressed: [c.pressed; 2], relief: flat, radius }, p.fg)
        }
    }
}

/// `s` in `style`, `share` of its size, on a key.
fn sized<'a>(s: String, style: Style, share: f32) -> text::Text<'a> {
    text::scaled(s, style, share).wrapping(Wrapping::None)
}

fn one_line<'a>(s: &'a str, style: Style, ink: Color) -> text::Text<'a> {
    in_line(text::text(s, style), ink)
}

/// On one line, cut where the room ends, at its right.
fn in_line(text: text::Text<'_>, ink: Color) -> text::Text<'_> {
    text
        .class(cosmic::theme::Text::Color(ink))
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .width(Length::Fill)
        .align_x(Alignment::End)
}

fn framed(event: window::Event) -> Message {
    match event {
        window::Event::Lights(e) => Message::Lights(e),
        window::Event::Menu => Message::WindowMenu,
        window::Event::Drag => Message::Drag,
        window::Event::Zoom => Message::ToggleMaximize,
    }
}

impl App {
    pub fn nevoa(&self) -> Element<'_, Message> {
        let (p, aside) = (self.look, self.history_w());
        let key = keys(self.size, aside, cols(self.drawn.0));
        let n = cols(self.drawn.0) as f32;
        let across = n * key.width + (n - 1.0) * GAP;
        let body = widget::column::with_children(vec![self.nevoa_display(across - 2.0 * TEXT_IN), self.nevoa_keys(key)]).width(across);
        let body = container(body).center(Length::Fill).padding(Padding { bottom: PAD, ..Padding::ZERO });
        let mut page = vec![body.into()];
        if aside > 0.0 {
            page.push(self.nevoa_history());
        }
        let page = widget::row::with_children(page).width(Length::Fill).height(Length::Fill);
        // With the frame that draws the bar, and before it is made.
        if let Some(id) = self.core.main_window_id() {
            sidebar::declare_bar(id, self.lights.active);
        }
        let window = widget::column::with_children(vec![self.nevoa_bar(), window::page(page, false, &p)]);
        // Nothing under the bar: it would cover the glass there.
        container(window)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::theme::Container::custom(move |_| container::Style {
                text_color: Some(p.fg),
                icon_color: Some(p.fg),
                ..Default::default()
            }))
            .into()
    }

    fn nevoa_bar(&self) -> Element<'_, Message> {
        // What is written on the bar, as clear as it is.
        let p = sidebar::on_glass(&self.look);
        let modes = segmented(
            vec![("Basic".into(), !self.advanced, Message::Advanced(false)), ("Scientific".into(), self.advanced, Message::Advanced(true))],
            p,
        );
        let bar = window::bar(self.lights, self.look, framed).maximized(self.core.window.is_maximized);
        let bar = bar.tabs(container(modes.small()).padding(Padding { left: MODES_IN, ..Padding::ZERO }));
        if self.history_w() <= 0.0 {
            return bar.view();
        }
        let mut head = vec![text::headline("History").width(Length::Fill).into()];
        if !self.history.is_empty() {
            head.push(self.small(p, sym::TRASH, "Clear History", SMALL_ICON, false, Message::ClearHistory));
        }
        let head = widget::row::with_children(head).align_y(Alignment::Center);
        bar.end(container(head).padding(Padding { left: 14.0, ..Padding::ZERO }).width(HISTORY_HEAD_W - window::buttons_w())).view()
    }

    /// A button with an icon alone, in the ink of `p`, flat until the pointer is on it; `on`:
    /// what it opens is open. `name` is for who hears the screen.
    fn small(&self, p: Palette, icon: Symbol, name: &'static str, size: f32, on: bool, message: Message) -> Element<'_, Message> {
        let radius = tokens::now().control.radius_small;
        let ink = if on { mark(&p) } else { p.fg };
        let style = move |fill: Option<Color>| widget::button::Style {
            background: fill.map(Background::Color),
            border_radius: radius.into(),
            text_color: Some(ink),
            icon_color: Some(ink),
            ..Default::default()
        };
        let c = p.control;
        let rest = on.then_some(c.row_on);
        let (hover, pressed) = if on { (c.row_on_hover, c.row_on_pressed) } else { (c.fill, c.pressed) };
        let icon = symbol(icon, size, text::WEIGHT_ROW).class(cosmic::theme::Text::Color(ink));
        let space = message.clone();
        let button = widget::button::custom(container(icon).center(Length::Fill))
            .on_press(message)
            .width(SMALL)
            .height(SMALL)
            .padding(0)
            .class(cosmic::theme::Button::Custom {
                active: Box::new(move |_, _| style(rest)),
                disabled: Box::new(move |_| style(rest)),
                hovered: Box::new(move |_, _| style(Some(hover))),
                pressed: Box::new(move |_, _| style(Some(pressed))),
            });
        // Told where the keyboard is, as the keys: it is never on what does not show it.
        plate::spaced(focus::named(button, name, radius, &p).no_tip().in_bar().view(), space)
    }

    fn nevoa_display(&self, room: f32) -> Element<'_, Message> {
        let p = self.look;
        let mut line = vec![self.small(self.look, sym::CLOCK, "History", CLOCK, self.history_open, Message::ToggleHistory)];
        if !self.expression.is_empty() {
            line.push(self.small(self.look, sym::DOC_ON_DOC, "Copy", SMALL_ICON, false, Message::Copy));
        }
        if self.drawn.0 {
            let unit = if self.prefs.degrees { "Deg" } else { "Rad" };
            line.push(text::emphasized(unit, Style::Subheadline).class(cosmic::theme::Text::Color(p.fg_subtle)).into());
        }
        // By the buttons there is less room: an error is smaller, to be read whole.
        line.push(match &self.error {
            Some(error) => {
                let buttons = SMALL * (line.len() as f32) + 6.0 * (line.len() as f32 + 1.0);
                let wide = text::width(error, Style::Body.font(), Style::Body.size()) + 2.0;
                let share = ((room - buttons) / wide).clamp(LEAST_ERROR, 1.0);
                in_line(text::scaled(error.as_str(), Style::Body, share), p.danger).into()
            }
            None if self.busy => one_line("…", Style::Title3, p.fg_subtle).into(),
            None if self.fresh => one_line(&self.asked, Style::Title3, p.fg_subtle).into(),
            None => widget::Space::new().width(Length::Fill).into(),
        });
        let line = widget::row::with_children(line).spacing(6).height(LINE_H).align_y(Alignment::Center);
        let field = container(self.field_view(room, p.fg)).height(FIGURES_H);
        widget::column::with_children(vec![line.into(), field.into()])
            .padding(Padding { top: DISPLAY_TOP, right: TEXT_IN, bottom: 0.0, left: TEXT_IN })
            .height(DISPLAY_H)
            .width(Length::Fill)
            .into()
    }

    fn nevoa_keys(&self, size: Size) -> Element<'_, Message> {
        let rows = (0..ROWS).map(|row| {
            let functions = FUNCTIONS.chunks(SCIENTIFIC_COLS - BASIC_COLS).nth(row).filter(|_| self.drawn.0);
            let basic = BASIC.chunks(BASIC_COLS).nth(row);
            let keys = functions.into_iter().chain(basic).flatten().map(|pad| self.nevoa_key(pad, size));
            widget::row::with_children(keys.collect::<Vec<_>>()).spacing(GAP).into()
        });
        widget::column::with_children(rows.collect::<Vec<_>>()).spacing(GAP).into()
    }

    fn nevoa_key(&self, pad: &Pad, size: Size) -> Element<'_, Message> {
        let (plate, ink) = face(pad.role, pad.key, &self.look);
        let share = share(size);
        let share = if pad.role == Role::Function { names_share(share, size.width, widest_name()) } else { share };
        let label: Element<'_, Message> = match pad.key {
            Key_::Back => symbol(sym::DELETE_LEFT, Style::KeyTool.size() * share, text::WEIGHT_ROW).into(),
            Key_::Point => sized(self.prefs.point().to_string(), Style::KeyDigit, share).into(),
            _ => {
                let style = match pad.role {
                    Role::Digit => Style::KeyDigit,
                    Role::Tool => Style::KeyTool,
                    Role::Operator => Style::KeySign,
                    Role::Function => Style::KeyName,
                };
                let (base, up) = exponent(pad.label);
                let base = sized(base, style, share);
                if up.is_empty() {
                    base.into()
                } else {
                    let raise = Padding { bottom: style.size() * share * EXPONENT_UP, ..Padding::ZERO };
                    let up = container(sized(up, style, share * EXPONENT).font(style.font_emphasized())).padding(raise);
                    widget::row::with_children(vec![base.into(), up.into()]).align_y(Alignment::Center).into()
                }
            }
        };
        let button = widget::button::custom(container(label).center(Length::Fill))
            .on_press(Message::Press(pad.key))
            .width(size.width)
            .height(size.height)
            .padding(0)
            .class(plate::face(ink));
        let radius = plate.radius;
        focus::ring(plate::raised_key(button, plate, Message::Space(pad.key)), radius, &self.look).into()
    }

    fn nevoa_history(&self) -> Element<'_, Message> {
        let p = self.look;
        let list: Element<'_, Message> = if self.history.is_empty() {
            container(text::body("No History").class(cosmic::theme::Text::Color(p.fg_subtle))).center(Length::Fill).into()
        } else {
            let figures = text::tabular(Style::Title2.font());
            let rows = self.history.iter().enumerate().map(|(i, entry)| {
                let lines = widget::column::with_children(vec![
                    // Whole, on as many lines as it takes.
                    text::text(&entry.expression, Style::Body)
                        .class(cosmic::theme::Text::Color(p.fg_subtle))
                        .wrapping(Wrapping::WordOrGlyph)
                        .width(Length::Fill)
                        .align_x(Alignment::End)
                        .into(),
                    one_line(&entry.result, Style::Title2, p.fg).font(figures).into(),
                ]);
                let row = widget::button::custom(lines)
                    .on_press(Message::Pick(i))
                    .padding([7.5, 10.0])
                    .width(Length::Fill)
                    .class(crate::flat(p.control.fill, p.control.pressed, tokens::now().control.radius));
                let row = plate::spaced(focus::ring(row, tokens::now().control.radius, &p).inside(), Message::Pick(i));
                chosen(row, i + 1 == self.history.len())
            });
            // One stop of Tab, on the newest; the arrows go along it, and it
            // scrolls to the one they are on.
            stop(self.tape_of(rows.collect(), p.window.page), &p)
        };
        let list = container(list).width(HISTORY_W).height(Length::Fill);
        cosmic::iced::widget::stack![list, plate::rule(p.control.line)].width(HISTORY_W).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KEY, keys_across};
    use cosmic::iced::Rectangle;
    use cosmic::iced::advanced::widget::operation::Focusable;
    use cosmic::iced::advanced::widget::{Id, Operation};

    fn set() -> lume_tokens::Set {
        lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set
    }

    #[test]
    fn the_keys_fill_the_window() {
        for n in [BASIC_COLS, SCIENTIFIC_COLS] {
            // Without what large letters may add to the bar.
            let across = keys_across(n, KEY) + 2.0 * PAD;
            let k = keys(Size::new(across, window_height()), 0.0, n);
            assert!((k.height - 66.6).abs() < 0.01 && k.width > 65.0 && k.width < 67.0, "{k:?}");
            assert_eq!(keys(Size::new(across + HISTORY_W, window_height()), HISTORY_W, n), k);
        }
        // The shortest: whole keys still, their labels smaller.
        let k = keys(Size::new(320.0, least_height()), 0.0, BASIC_COLS);
        assert!(k.height >= 40.0 - 0.01 && share(k) < 1.0, "{k:?}");
        // Maximized: no larger than the largest.
        let k = keys(Size::new(2560.0, 1400.0), 0.0, SCIENTIFIC_COLS);
        assert_eq!(k, Size::new(KEY_MAX * WIDEST, KEY_MAX));
        // The scientific in a narrow one: all of them in it.
        let k = keys(Size::new(440.0, window_height()), 0.0, SCIENTIFIC_COLS);
        assert!(8.0 * k.width + 7.0 * GAP <= 410.0 + 0.01);
    }

    /// The window is wider for larger letters, by what the modes' take.
    #[test]
    fn large_letters_widen_the_window() {
        let at = |letters: f32| least_width_with(letters);
        assert!(at(11.0) < at(13.0) && at(13.0) < at(20.0), "{} {} {}", at(11.0), at(13.0), at(20.0));
        // The largest there can be, three times the letters: past the keys, which are 320 wide with their sides.
        assert!(at(33.0) > keys_across(BASIC_COLS, KEY) + 2.0 * PAD, "{}", at(33.0));
    }

    /// The window is as wide as its keys or as its bar with the modes, whichever is wider, at the letters of the
    /// Settings. (In a process of its own: they are the same for all of it.)
    #[test]
    fn the_modes_are_whole_with_any_letters() {
        const ALONE: &str = "LUME_CALC_TEST_ALONE";
        if !on() {
            return;
        }
        if std::env::var_os(ALONE).is_none() {
            let ran = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "nevoa::tests::the_modes_are_whole_with_any_letters", "--nocapture"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&ran.stdout).into_owned() + &String::from_utf8_lossy(&ran.stderr);
            assert!(ran.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let keys = keys_across(BASIC_COLS, KEY) + 2.0 * PAD;
        let of = |letters: f32| {
            lume_ui::text::set_scale(letters / tokens::now().segmented.small_text);
            let (window, bar) = (crate::width(false, false), least_width_with(letters));
            assert!((least_width() - bar).abs() <= 1.0, "{letters}: {} and {bar}", least_width());
            assert_eq!(window, keys.max(least_width()), "{letters}");
            (window, bar)
        };
        // Twice the letters: the modes take less than the keys do, and the window is the keys'.
        let (window, bar) = of(24.0);
        assert!(bar < keys && window == keys, "{window}, {bar}");
        // Three times: more than they do.
        let (window, bar) = of(33.0);
        assert!(bar > keys && window > keys, "{window}, {bar}");
    }

    /// The drawing's own accents are drawn as they are.
    #[test]
    fn an_accent_that_reads_is_kept() {
        let set = set();
        for (dark, accent) in [(true, 0xABB1FF_u32), (false, 0x4149BE)] {
            let accent = Color::from_rgb8((accent >> 16) as u8, (accent >> 8) as u8, accent as u8);
            assert_eq!(mark(&Palette::of(&set, dark, accent, 1.0, false)), accent);
        }
    }

    /// From the top of a letter to the foot of a `g`, in the interface's fonts,
    /// is less than 1.22 of its size; and the caret's room is the display's own.
    #[test]
    fn the_largest_figures_are_whole() {
        assert!(FIGURES_MAX * 1.22 <= FIGURES_H);
        assert!(CARET_GAP + 1.0 < TEXT_IN);
    }

    /// Of one colour and without a shadow; a digit and a function are told
    /// apart at rest, and each state from the one before it.
    #[test]
    fn the_keys_are_flat_and_told_apart() {
        let set = set();
        for dark in [true, false] {
            let p = Palette::of(&set, dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
            for pad in BASIC.iter().chain(&FUNCTIONS) {
                let (plate, _) = face(pad.role, pad.key, &p);
                for [top, base] in [plate.rest, plate.hover, plate.pressed] {
                    assert_eq!(top, base, "{} dark {dark}", pad.label);
                }
                assert!(plate.relief.shadows.iter().all(|s| s.color.a == 0.0), "{} dark {dark}", pad.label);
                if pad.key != Key_::Equals {
                    assert!(plate.rest[0].a < plate.hover[0].a && plate.hover[0].a < plate.pressed[0].a, "{} dark {dark}", pad.label);
                }
            }
            let rest = |role| face(role, Key_::Point, &p);
            assert_ne!(rest(Role::Digit).0.rest, rest(Role::Function).0.rest);
            assert_ne!(rest(Role::Digit).1, rest(Role::Operator).1);
        }
    }

    #[test]
    fn exponents_are_letters() {
        for (label, base, up) in [("x²", "x", "2"), ("xʸ", "x", "y"), ("eˣ", "e", "x"), ("sin⁻¹", "sin", "−1"), ("log", "log", ""), ("|x|", "|x|", "")] {
            assert_eq!(exponent(label), (base.into(), up.into()));
        }
    }

    /// With the accent of the drawing and with others a person may pick.
    #[test]
    fn every_key_reads() {
        let set = set();
        for (dark, ground) in [(true, Color::from_rgb8(0x1B, 0x1C, 0x20)), (false, Color::WHITE)] {
            for accent in [0xABB1FF_u32, 0x4149BE, 0x006ECE, 0xFF9500] {
                let accent = Color::from_rgb8((accent >> 16) as u8, (accent >> 8) as u8, accent as u8);
                let p = Palette::of(&set, dark, accent, 1.0, false);
                for pad in BASIC.iter().chain(&FUNCTIONS) {
                    let (plate, ink) = face(pad.role, pad.key, &p);
                    for fill in [plate.rest, plate.hover, plate.pressed].concat() {
                        let c = contrast(ink, over(ground, fill, fill.a));
                        // The functions' letters are not large ones.
                        let least = if pad.role == Role::Function { 4.5 } else { READS };
                        assert!(c >= least, "{} dark {dark} {accent:?}: {c:.2}", pad.label);
                    }
                }
            }
        }
    }

    /// One size for all the names, that leaves the longest its room; and as
    /// they were where it has it.
    #[test]
    fn the_functions_names_have_room_at_their_sides() {
        for letters in [11.0_f32, 12.5, 18.0, 24.0] {
            let widest = widest_name() * letters / 12.5;
            for width in [39.0_f32, 67.0, 90.0, 144.0] {
                let share = names_share(1.0, width, widest);
                assert!(share <= 1.0 && widest * share <= width - 2.0 * NAME_IN + 0.01, "{letters} in {width}: {share}");
                assert!(share == 1.0 || (widest * share - (width - 2.0 * NAME_IN)).abs() < 0.01);
            }
        }
        assert!(FUNCTIONS.iter().all(|pad| name_width(pad.label, Style::KeyName) <= widest_name()));
    }

    /// The ring round a key does not touch the one beside it.
    #[test]
    fn the_ring_goes_between_the_keys() {
        let t = set().control;
        assert!(t.focus_gap + t.focus_w < GAP, "{} {}", t.focus_gap, t.focus_w);
    }

    /// The places of the window that take the keyboard, each with whether it has it.
    struct Places(Vec<(Rectangle, bool)>);

    impl Operation for Places {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
            self.0.push((bounds, state.is_focused()));
        }
    }

    /// From the display Tab goes to the first key, along all of them to =, and
    /// comes back to the display by the buttons over it, which Shift+Tab goes to
    /// first. It never stops where nothing has the keyboard.
    #[test]
    fn tab_goes_from_the_display_to_the_keys_and_back_by_the_buttons() {
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::advanced::widget::operation::{Outcome, focusable};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        if !on() {
            return;
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut app = crate::tests::app();
        app.expression = "12".into();
        let mut ui = UserInterface::build(app.nevoa(), Size::new(320.0, window_height()), Cache::default(), &mut renderer);
        let mut run = |mut op: Box<dyn Operation<()>>| {
            loop {
                ui.operate(&renderer, op.as_mut());
                match op.finish() {
                    Outcome::Chain(next) => op = next,
                    Outcome::None | Outcome::Some(()) => break,
                }
            }
            let mut places = Places(Vec::new());
            ui.operate(&renderer, &mut places);
            let with: Vec<Rectangle> = places.0.iter().filter(|(_, focused)| *focused).map(|(bounds, _)| *bounds).collect();
            assert_eq!(with.len(), 1, "{with:?}");
            with[0]
        };
        let entry = run(Box::new(focusable::focus(App::entry_id())));
        let key = |i: usize| -> Box<dyn Fn(Rectangle) -> bool> {
            let size = keys(Size::new(320.0, window_height()), 0.0, BASIC_COLS);
            Box::new(move |b: Rectangle| {
                let (col, row) = ((b.x - PAD) / (size.width + GAP), (b.y - window::height() - DISPLAY_H) / (size.height + GAP));
                (b.height - size.height).abs() < 0.5 && (col.round() as usize, row.round() as usize) == (i % BASIC_COLS, i / BASIC_COLS)
            })
        };
        for i in 0..BASIC.len() {
            let at = run(Box::new(focusable::focus_next()));
            assert!(key(i)(at), "stop {i} is at {at:?}");
        }
        // Basic | Scientific, the history's, the copy's.
        let over: Vec<Rectangle> = (0..3).map(|_| run(Box::new(focusable::focus_next()))).collect();
        assert!(over[0].y < window::height() && over[1..].iter().all(|b| b.y > window::height() && b.y < entry.y), "{over:?}");
        assert_eq!(run(Box::new(focusable::focus_next())), entry);
        assert_eq!(run(Box::new(focusable::focus_previous())), over[2]);
        assert_eq!(run(Box::new(focusable::focus_previous())), over[1]);
    }

    /// Tab stops once in the history, on the newest; the arrows, Home and End
    /// go to the others, and the one with the keyboard is seen whole.
    #[test]
    fn the_history_is_one_stop_and_scrolls_to_the_place() {
        use cosmic::iced::advanced::clipboard;
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::advanced::widget::operation::{Outcome, Scrollable, focusable};
        use cosmic::iced::keyboard::key::{Named, NativeCode, Physical};
        use cosmic::iced::keyboard::{self, Key, Location, Modifiers};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::{Event, Vector, mouse};

        /// The place with the keyboard, and what the history is seen through.
        #[derive(Default)]
        struct Seen {
            at: Option<Rectangle>,
            through: Option<(Rectangle, f32)>,
        }
        impl Operation for Seen {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
                if state.is_focused() {
                    self.at = Some(bounds);
                }
            }
            fn scrollable(&mut self, _: Option<&Id>, bounds: Rectangle, content: Rectangle, by: Vector, _: &mut dyn Scrollable) {
                if content.height > bounds.height {
                    self.through = Some((bounds, by.y));
                }
            }
        }

        if !on() {
            return;
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut app = crate::tests::app();
        app.history = (0..30).map(|i| crate::engine::Entry { expression: format!("{i}+1"), result: (i + 1).to_string(), exact: String::new() }).collect();
        app.drawn.1 = true;
        app.size = Size::new(320.0 + HISTORY_W, window_height());
        assert!(app.history_w() > 0.0);
        type Ui<'a> = UserInterface<'a, Message, cosmic::Theme, cosmic::Renderer>;
        let mut ui: Ui<'_> = UserInterface::build(app.nevoa(), app.size, Cache::default(), &mut renderer);
        let run = |ui: &mut Ui<'_>, renderer: &cosmic::Renderer, mut op: Box<dyn Operation<()>>| {
            loop {
                ui.operate(renderer, op.as_mut());
                match op.finish() {
                    Outcome::Chain(next) => op = next,
                    Outcome::None | Outcome::Some(()) => break,
                }
            }
        };
        let press = |ui: &mut Ui<'_>, renderer: &mut cosmic::Renderer, key: Named| {
            let event = Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(key),
                modified_key: Key::Named(key),
                physical_key: Physical::Unidentified(NativeCode::Unidentified),
                location: Location::Standard,
                modifiers: Modifiers::empty(),
                text: None,
                repeat: false,
            });
            let _ = ui.update(&[event], mouse::Cursor::Unavailable, renderer, &mut clipboard::Null, &mut Vec::new());
        };
        // Whole in what is seen of the history; where it is in all of it.
        let whole = |ui: &mut Ui<'_>, renderer: &cosmic::Renderer| {
            let mut seen = Seen::default();
            ui.operate(renderer, &mut seen);
            let (at, (through, by)) = (seen.at.expect("nothing has the keyboard"), seen.through.expect("all of it is seen"));
            let top = at.y - through.y - by;
            assert!(at.x >= through.x && top > -0.5 && top + at.height < through.height + 0.5, "{at:?} by {by} in {through:?}");
            at.y
        };
        run(&mut ui, &renderer, Box::new(focusable::focus(App::entry_id())));
        // Along the keys, and one more.
        for _ in 0..=BASIC.len() {
            run(&mut ui, &renderer, Box::new(focusable::focus_next()));
        }
        let newest = whole(&mut ui, &renderer);
        press(&mut ui, &mut renderer, Named::ArrowDown);
        assert_eq!(whole(&mut ui, &renderer), newest, "it came in on the newest");
        press(&mut ui, &mut renderer, Named::ArrowUp);
        assert!(whole(&mut ui, &renderer) < newest);
        press(&mut ui, &mut renderer, Named::Home);
        let oldest = whole(&mut ui, &renderer);
        press(&mut ui, &mut renderer, Named::ArrowUp);
        assert_eq!(whole(&mut ui, &renderer), oldest);
        press(&mut ui, &mut renderer, Named::End);
        assert_eq!(whole(&mut ui, &renderer), newest);
        // The next one is out of it: the modes, in the bar.
        run(&mut ui, &renderer, Box::new(focusable::focus_next()));
        let mut seen = Seen::default();
        ui.operate(&renderer, &mut seen);
        assert!(seen.at.is_some_and(|at| at.y < window::height()), "{:?}", seen.at);
    }
}
