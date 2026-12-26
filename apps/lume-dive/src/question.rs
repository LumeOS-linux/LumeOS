// SPDX-License-Identifier: GPL-3.0-or-later
//! The short question under the pill, with yes and no.
//!
//! A yes is a press and a release on its button, some time after the question came up: a click that was on its way is none. Whether it
//! was the user is for the daemon to say, which asks `lume-comp`; if it was not, the question is there again and says why. The keyboard
//! never says yes, as any program can type. It says no, and other words are a new request.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::widget::{column, container, row, text};
use cosmic::iced::advanced::text::{Ellipsize, LineHeight, Paragraph, Renderer, Shaping, Text, Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Size, Vector, alignment, mouse};
use cosmic::widget::{Id, mouse_area, text_input};
use lume_dive_core::protocol::Spot;
use lume_dive_core::question::{Question, pt, typed_answer};

/// Nobody but the user presses "Sim". With `a11y` of libcosmic the buttons of the HUD would be on the accessibility bus,
/// where any program can press them, and another package of the same build can turn it on. The build ends here then:
/// `iced_accessibility` is ambiguous, because libcosmic has one too.
mod no_a11y {
    mod none {
        pub mod iced_accessibility {}
    }
    #[allow(unused_imports)]
    use self::{iced_accessibility as _, none::*};
    #[allow(unused_imports)]
    use cosmic::*;
}

pub const ARMS_AFTER: Duration = Duration::from_millis(700);
pub const WIDTH: f32 = 420.0;
pub(crate) const PAD: f32 = 12.0;
const FOOT_H: f32 = 32.0;
/// Fixed, so that the bench knows where to click.
const BUTTON_W: f32 = 64.0;
const GAP: f32 = 8.0;
pub(crate) const LINE_H: f32 = 19.0;
pub(crate) const LINE_SIZE: f32 = 14.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Touch {
    Press(bool),
    Release(bool),
    Leave,
    Armed,
    Typed(String),
    Enter,
}

/// What the user did about the question.
#[derive(Debug, PartialEq, Eq)]
pub enum Said {
    Answer(bool),
    /// Other words: a new request, which ends the question with a no.
    Request(String),
}

#[derive(Debug, Clone)]
pub struct Asked {
    question: Question,
    /// Height of the line, as the card draws it.
    line_h: f32,
    since: Instant,
    pressed: Option<bool>,
    typed: String,
    /// Why the last yes was none.
    note: Option<&'static str>,
    note_h: f32,
}

impl Asked {
    pub fn new(question: Question) -> Self {
        let line_h = drawn(&question.line()).height;
        Self { question, line_h, since: Instant::now(), pressed: None, typed: String::new(), note: None, note_h: 0.0 }
    }

    pub fn id(&self) -> u64 {
        self.question.id
    }

    pub fn field() -> Id {
        Id::new("dive-answer")
    }

    /// It stays open, and the user reads why.
    pub fn stays(&mut self, why: &'static str) {
        (self.pressed, self.note) = (None, Some(why));
        self.note_h = GAP + drawn(why).height;
    }

    fn armed(&self) -> bool {
        self.since.elapsed() >= ARMS_AFTER
    }

    pub fn touch(&mut self, touch: Touch) -> Option<Said> {
        match touch {
            // "No" is always safe to take.
            Touch::Press(go) => self.pressed = Some(go).filter(|go| !go || self.armed()),
            Touch::Release(go) => return self.pressed.take().filter(|pressed| *pressed == go).map(Said::Answer),
            Touch::Leave => self.pressed = None,
            Touch::Armed => {}
            // What was being typed somewhere else when the question took the keyboard is not for it.
            Touch::Typed(words) if self.armed() => self.typed = words,
            Touch::Typed(_) => {}
            Touch::Enter => {
                let words = self.typed.trim();
                if words.is_empty() || !self.armed() {
                    return None;
                }
                match typed_answer(words) {
                    Some(true) => self.stays(pt::ONLY_BY_A_CLICK),
                    Some(false) => return Some(Said::Answer(false)),
                    None => return Some(Said::Request(words.to_string())),
                }
            }
        }
        None
    }

    pub fn height(&self) -> f32 {
        2.0 * PAD + self.line_h + self.note_h + GAP + FOOT_H
    }

    /// Centres of "Sim" and "Não", from the top centre of the card.
    pub fn buttons(&self) -> [(f32, f32); 2] {
        let y = self.height() - PAD - FOOT_H * 0.5;
        let no = WIDTH * 0.5 - PAD - BUTTON_W * 0.5;
        [(no - BUTTON_W - GAP, y), (no, y)]
    }

    /// Where "Sim" is, on a surface that is `width` wide and has the card in the middle, from `top` on.
    pub fn yes(&self, width: f32, top: f32) -> Spot {
        let [(dx, dy), _] = self.buttons();
        let (x, y) = (width * 0.5 + dx - BUTTON_W * 0.5, top + dy - FOOT_H * 0.5);
        Spot { x: x.into(), y: y.into(), width: BUTTON_W.into(), height: FOOT_H.into() }
    }

    pub fn view<Msg: Clone + 'static>(&self, on: impl Fn(Touch) -> Msg + Copy + 'static) -> Element<'_, Msg> {
        let said = |words: String, color: Color| {
            text(words)
                .size(LINE_SIZE)
                .font(cosmic::font::default())
                .shaping(Shaping::Advanced)
                .line_height(LineHeight::Absolute(LINE_H.into()))
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill)
                .class(cosmic::theme::Text::Color(color))
        };
        let line = said(self.question.line(), Color::from_rgb(0.95, 0.97, 1.0));
        let note = self.note.map(|why| said(why.into(), Color::from_rgb(1.0, 0.80, 0.52)));
        let field = text_input(pt::FIELD, &self.typed)
            .id(Self::field())
            .on_input(move |words| on(Touch::Typed(words)))
            .on_submit(move |_| on(Touch::Enter))
            .style(crate::glass_input_style())
            .padding([6, 10])
            .size(13.0)
            .width(Length::Fill);
        let go = if self.armed() { 0.95 } else { 0.40 };
        let foot = row![
            field,
            button(pt::YES, Color::from_rgba(1.0, 1.0, 1.0, 0.12), go, true, on),
            button(pt::NO, Color::from_rgb(0.173, 0.451, 0.671), 1.0, false, on),
        ]
        .spacing(GAP)
        .height(Length::Fixed(FOOT_H))
        .align_y(Alignment::Center);
        let words = column![line].push_maybe(note).spacing(GAP);
        container(column![words, cosmic::iced::widget::space::vertical(), foot])
            .width(Length::Fixed(WIDTH))
            .height(Length::Fixed(self.height()))
            .padding(Padding::new(PAD))
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.05, 0.06, 0.09, 0.94))),
                border: Border { radius: 16.0.into(), width: 1.0, color: Color::from_rgba(1.0, 1.0, 1.0, 0.16) },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.34),
                    offset: Vector::new(0.0, 6.0),
                    blur_radius: 18.0,
                },
                ..container::Style::default()
            })
            .into()
    }
}

/// The room that `said` takes in the card, measured with the font it is drawn with: nothing of it may be cut.
pub(crate) fn drawn(said: &str) -> Size {
    <cosmic::Renderer as Renderer>::Paragraph::with_text(Text {
        content: said,
        bounds: Size::new(WIDTH - 2.0 * PAD, f32::INFINITY),
        size: LINE_SIZE.into(),
        line_height: LineHeight::Absolute(LINE_H.into()),
        font: cosmic::font::default(),
        align_x: cosmic::iced::advanced::text::Alignment::Left,
        align_y: alignment::Vertical::Top,
        shaping: Shaping::Advanced,
        wrapping: Wrapping::WordOrGlyph,
        ellipsize: Ellipsize::None,
    })
    .min_bounds()
}

fn button<'a, Msg: Clone + 'static>(label: &'a str, fill: Color, alpha: f32, go: bool, on: impl Fn(Touch) -> Msg) -> Element<'a, Msg> {
    let face = container(text(label).size(13.0).class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, alpha))))
        .center_x(Length::Fixed(BUTTON_W))
        .center_y(Length::Fixed(FOOT_H))
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: (FOOT_H * 0.5).into(), ..Border::default() },
            ..container::Style::default()
        });
    mouse_area(face)
        .on_press(on(Touch::Press(go)))
        .on_release(on(Touch::Release(go)))
        .on_exit(on(Touch::Leave))
        .interaction(mouse::Interaction::Pointer)
        .into()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lume_dive_core::question::{Does, FILE_NAME_MAX, InApp, NAME_MAX, Place, Which};

    pub(crate) fn question(id: u64) -> Question {
        Question {
            id,
            does: Does::Press,
            what: "Excluir conta".into(),
            which: None,
            inside: String::new(),
            near: String::new(),
            dialog: false,
            keys: None,
            text: None,
            code: false,
            deal: Default::default(),
            gains: Vec::new(),
            guess: false,
            in_menu: false,
            already: None,
            loses: false,
            in_page: true,
            site: vec!["loja.exemplo.com".into()],
            ttl_ms: 30_000,
        }
    }

    impl Asked {
        pub(crate) fn says(&self) -> Option<&'static str> {
            self.note
        }

        pub(crate) fn arm(&mut self) {
            self.since -= ARMS_AFTER;
        }
    }

    #[test]
    fn only_a_press_and_a_release_on_the_same_button_answers() {
        let mut asked = Asked::new(question(7));
        // a click that was on its way, and one released after it was armed
        assert_eq!((asked.touch(Touch::Press(true)), asked.touch(Touch::Release(true))), (None, None));
        asked.touch(Touch::Press(true));
        asked.arm();
        assert_eq!(asked.touch(Touch::Release(true)), None);
        // a release alone, another button, and a press that left
        assert_eq!(asked.touch(Touch::Release(true)), None);
        asked.touch(Touch::Press(false));
        assert_eq!(asked.touch(Touch::Release(true)), None);
        asked.touch(Touch::Press(true));
        asked.touch(Touch::Leave);
        assert_eq!(asked.touch(Touch::Release(true)), None);

        asked.touch(Touch::Press(true));
        assert_eq!(asked.touch(Touch::Release(true)), Some(Said::Answer(true)));
        assert_eq!(asked.touch(Touch::Release(true)), None, "once");
        // no is taken at once
        let mut asked = Asked::new(question(8));
        asked.touch(Touch::Press(false));
        assert_eq!(asked.touch(Touch::Release(false)), Some(Said::Answer(false)));
    }

    #[test]
    fn the_keyboard_says_no_and_never_yes() {
        let mut asked = Asked::new(question(7));
        // the user was typing in another app
        asked.touch(Touch::Typed("sim".into()));
        assert_eq!(asked.touch(Touch::Enter), None);
        asked.arm();
        assert_eq!(asked.touch(Touch::Enter), None);
        let before = asked.height();
        for words in ["sim", "Yes!", "ok", "pode"] {
            asked.touch(Touch::Typed(words.into()));
            assert_eq!((asked.touch(Touch::Enter), asked.note), (None, Some(pt::ONLY_BY_A_CLICK)), "{words}");
        }
        assert!(asked.height() >= before + LINE_H && asked.buttons()[0].1 > before - PAD - FOOT_H, "the note has its own room");
        for (words, said) in [
            ("Não", Said::Answer(false)),
            (" abre o firefox ", Said::Request("abre o firefox".into())),
        ] {
            asked.touch(Touch::Typed(words.into()));
            assert_eq!(asked.touch(Touch::Enter), Some(said));
        }
    }

    #[test]
    fn the_whole_question_fits_in_its_card_and_the_card_in_the_panel() {
        let bank = format!("www.bb.com.br.{}golpe.com", "seguro-".repeat(8));
        let short = Asked::new(question(1)).height();
        let room = WIDTH - 2.0 * PAD;
        for what in ["W".repeat(NAME_MAX), "EXCLUIR TODOS OS PEDIDOS ".repeat(6), "inconstitucionalissimamente ".repeat(5)] {
            let long = Asked::new(Question { what, site: vec![bank.clone(), bank.clone()], ..question(1) });
            let line = drawn(&long.question.line());
            assert!(line.width <= room && line.height >= 5.0 * LINE_H, "{line:?}");
            // the site stands in the last rows: the line has all the room it takes, above the buttons
            assert!(long.buttons()[0].1 - FOOT_H * 0.5 >= PAD + line.height + GAP);
            assert!(long.height() > short);
        }
        // letters that the font draws wide need more rows than as many narrow ones
        assert!(drawn(&"W".repeat(60)).height > drawn(&"i".repeat(60)).height);
        let file = "W".repeat(FILE_NAME_MAX);
        let program = Asked::new(Question { does: Does::InApp(InApp::OpenProgram), what: file.clone(), near: file, site: Vec::new(), ..question(1) });
        let line = drawn(&program.question.line());
        assert!(line.width <= room && program.buttons()[0].1 - FOOT_H * 0.5 >= PAD + line.height + GAP);
        assert!(crate::panel::size(false, program.height()).height >= crate::panel::TOP + crate::PILL_H + 8.0 + program.height());
        let closes = Asked::new(Question { does: Does::Close, what: "W".repeat(60), loses: true, site: Vec::new(), ..question(1) });
        let line = drawn(&closes.question.line());
        assert!(line.width <= room && closes.buttons()[0].1 - FOOT_H * 0.5 >= PAD + line.height + GAP);
        let which = Some(Which { program: "W".repeat(60), private: false, place: Some(Place::Elsewhere) });
        let untitled = Asked::new(Question { does: Does::Close, what: "W".repeat(60), which, loses: true, site: Vec::new(), ..question(1) });
        let line = drawn(&untitled.question.line());
        assert!(line.width <= room && untitled.buttons()[0].1 - FOOT_H * 0.5 >= PAD + line.height + GAP);
        let long = Asked::new(Question { what: "W".repeat(NAME_MAX), site: vec![bank.clone(), bank], ..question(1) });
        let size = crate::panel::size(false, long.height());
        assert!(size.height >= crate::panel::TOP + crate::PILL_H + 8.0 + long.height());
    }
}
