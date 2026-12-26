// SPDX-License-Identifier: GPL-3.0-or-later
//! What the user reads before they let the Dive act on this computer, and the button that lets it.
//!
//! The button takes a press and a release once the end of the text was in view, and stands where the daemon is told that it does: that one asks
//! `lume-comp` whether a mouse, a touchpad or a screen of this computer pressed there. No key presses it.

use std::time::Duration;

use cosmic::Element;
use cosmic::iced::advanced::text::{LineHeight, Shaping, Wrapping};
use cosmic::iced::widget::{column, container, row, text};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Vector, mouse};
use cosmic::widget::mouse_area;
use lume_dive_core::clock::now_ms;
use lume_dive_core::protocol::Spot;

use crate::question::{LINE_H, LINE_SIZE, PAD, WIDTH, drawn};

/// How the text says that it has something under it.
const SCROLL_ON: &str = "Role o texto até o fim para poder liberar";
const LET_IT: &str = "Entendi, pode agir aqui";
const NOT_NOW: &str = "Agora não";

/// The part of the text that is in view.
const ROOM: f32 = 290.0;
const FOOT_H: f32 = 34.0;
const NO_W: f32 = 92.0;
const GAP: f32 = 8.0;
const LET_W: f32 = WIDTH - 2.0 * PAD - GAP - NO_W;
/// A click that was on its way as the button came to life lets nothing.
const ARMS_AFTER: Duration = Duration::from_millis(700);

/// What the Dive does when it acts. Whoever changes what this tells of counts `lume_dive_core::let_act::TOLD_OF_ACTS` up, and the user is asked
/// again. `HOW_TO_STOP` stands for the Esc of the lume-comp that runs.
const TELLS: &str = "Se você liberar, o Dive passa a agir neste computador: clica, escreve, arrasta, abre programas e mexe nas janelas, para fazer o que você pedir.\n\
     Antes de apagar, enviar ou comprar, e quando não sabe o que um botão faz, ele pergunta e espera. O «Sim» só vale pelo mouse, pelo touchpad ou pela tela deste computador. Para dizer não, serve também a palavra, o tablet ou o celular.\n\
     Ele não mexe em terminal, nem em outro lugar que dê comandos ao sistema. Se uma página não diz se tem um terminal dentro, ele pergunta antes. Em programa que ele não reconhece, não mexe.\n\
     Ao agir, ele envia à IA a foto da tela como ela está, também com um gerenciador de senhas ou a tela do celular à vista. Isto muda o que você leu ao ligar: aquela proteção só vale quando ele só olha.\n\
     Com uma janela da sua lista de privadas à vista, nada é enviado e o Dive avisa.\n\
     Ele pode errar. Para parar, HOW_TO_STOP, ou use o botão de parar, na janela dele.\n\
     Isto vale só neste computador. Para voltar atrás, abra os ajustes do Dive e clique em «Voltar a só olhar».";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Touch {
    /// The end of the text is in view.
    Read,
    /// On the button that lets it (`true`), or on the other one.
    Press(bool),
    Release(bool),
    Leave,
}

/// What the user did about it.
#[derive(Debug, PartialEq, Eq)]
pub enum Said {
    /// And since when that button could be pressed, as `lume-comp` counts.
    Lets(u64),
    NotNow,
}

#[derive(Debug, Clone)]
pub struct Notice {
    says: String,
    /// Since when the button counts.
    from_ms: Option<u64>,
    pressed: Option<bool>,
    /// Why the last click let nothing.
    note: Option<String>,
    note_h: f32,
}

impl Notice {
    pub fn new(how_to_stop: &str) -> Self {
        Self { says: TELLS.replace("HOW_TO_STOP", how_to_stop), from_ms: None, pressed: None, note: None, note_h: 0.0 }
    }

    pub fn touch(&mut self, touch: Touch) -> Option<Said> {
        let counts = self.from_ms.filter(|from| now_ms() >= *from);
        match touch {
            Touch::Read => {
                self.from_ms.get_or_insert_with(|| now_ms() + ARMS_AFTER.as_millis() as u64);
            }
            Touch::Press(lets) => self.pressed = Some(lets).filter(|lets| !lets || counts.is_some()),
            Touch::Release(lets) => {
                return match (self.pressed.take().filter(|pressed| *pressed == lets), counts) {
                    (Some(true), Some(from)) => Some(Said::Lets(from)),
                    (Some(false), _) => Some(Said::NotNow),
                    _ => None,
                };
            }
            Touch::Leave => self.pressed = None,
        }
        None
    }

    /// It stays, and says why.
    pub fn stays(&mut self, why: String) {
        self.pressed = None;
        self.note_h = GAP + drawn(&why).height;
        self.note = Some(why);
    }

    pub fn height(&self) -> f32 {
        2.0 * PAD + ROOM + self.note_h + GAP + FOOT_H
    }

    /// Where the button that lets it is, on a surface that is `width` wide and has the card in the middle, from `top` on.
    pub fn lets_at(&self, width: f32, top: f32) -> Spot {
        let (x, y) = ((width - WIDTH) * 0.5 + PAD, top + self.height() - PAD - FOOT_H);
        Spot { x: x.into(), y: y.into(), width: LET_W.into(), height: FOOT_H.into() }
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
        let whole = cosmic::widget::scrollable(said(self.says.clone(), Color::from_rgb(0.95, 0.97, 1.0)))
            .on_scroll(move |seen| on(if crate::is_at_the_end(seen.absolute_offset().y, seen.bounds().height, seen.content_bounds().height) { Touch::Read } else { Touch::Leave }))
            .height(Length::Fixed(ROOM));
        let note = self.note.clone().map(|why| said(why, Color::from_rgb(1.0, 0.80, 0.52)));
        let read = self.from_ms.is_some();
        let foot = row![
            button(if read { LET_IT } else { SCROLL_ON }, LET_W, if read { Color::from_rgb(0.173, 0.451, 0.671) } else { Color::from_rgba(1.0, 1.0, 1.0, 0.07) }, if read { 1.0 } else { 0.55 }, true, on),
            button(NOT_NOW, NO_W, Color::from_rgba(1.0, 1.0, 1.0, 0.12), 0.95, false, on),
        ]
        .spacing(GAP)
        .height(Length::Fixed(FOOT_H))
        .align_y(Alignment::Center);
        container(column![column![whole].push_maybe(note).spacing(GAP), cosmic::iced::widget::space::vertical(), foot])
            .width(Length::Fixed(WIDTH))
            .height(Length::Fixed(self.height()))
            .padding(Padding::new(PAD))
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.05, 0.06, 0.09, 0.94))),
                border: Border { radius: 16.0.into(), width: 1.0, color: Color::from_rgba(1.0, 1.0, 1.0, 0.16) },
                shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.34), offset: Vector::new(0.0, 6.0), blur_radius: 18.0 },
                ..container::Style::default()
            })
            .into()
    }
}

fn button<'a, Msg: Clone + 'static>(label: &'a str, width: f32, fill: Color, alpha: f32, lets: bool, on: impl Fn(Touch) -> Msg) -> Element<'a, Msg> {
    let face = container(text(label).size(13.0).class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, alpha))))
        .center_x(Length::Fixed(width))
        .center_y(Length::Fixed(FOOT_H))
        .style(move |_| container::Style { background: Some(Background::Color(fill)), border: Border { radius: (FOOT_H * 0.5).into(), ..Border::default() }, ..container::Style::default() });
    mouse_area(face)
        .on_press(on(Touch::Press(lets)))
        .on_release(on(Touch::Release(lets)))
        .on_exit(on(Touch::Leave))
        .interaction(mouse::Interaction::Pointer)
        .into()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    impl Notice {
        /// Read some time ago.
        pub(crate) fn arm(&mut self) {
            self.from_ms = Some(now_ms().saturating_sub(1));
        }

        pub(crate) fn note(&self) -> Option<&str> {
            self.note.as_deref()
        }
    }

    #[test]
    fn it_lets_nothing_before_the_end_of_the_text_was_in_view() {
        let mut notice = Notice::new("aperte Esc");
        let clicks = |notice: &mut Notice, lets| {
            notice.touch(Touch::Press(lets));
            notice.touch(Touch::Release(lets))
        };
        assert_eq!(clicks(&mut notice, true), None);
        notice.touch(Touch::Read);
        assert_eq!(clicks(&mut notice, true), None, "a click that was on its way");
        // pressed too soon, and let go in time
        notice.touch(Touch::Press(true));
        notice.arm();
        assert_eq!(notice.touch(Touch::Release(true)), None);
        // on one button and off the other, and one that went away
        notice.touch(Touch::Press(false));
        assert_eq!(notice.touch(Touch::Release(true)), None);
        notice.touch(Touch::Press(true));
        notice.touch(Touch::Leave);
        assert_eq!(notice.touch(Touch::Release(true)), None);
        assert!(matches!(clicks(&mut notice, true), Some(Said::Lets(from)) if from <= now_ms()));
        assert_eq!(clicks(&mut Notice::new(""), false), Some(Said::NotNow), "that one counts at once");
    }

    /// It ends with how to take it back, and only scrolling shows that.
    #[test]
    fn the_text_says_all_that_changes_and_is_longer_than_its_room() {
        let notice = Notice::new("aperte Esc");
        assert!(drawn(&notice.says).height > ROOM + LINE_H && drawn(&notice.says).width <= WIDTH - 2.0 * PAD);
        for part in [
            "clica, escreve, arrasta, abre programas",
            "Antes de apagar, enviar ou comprar",
            "Ele não mexe em terminal, nem em outro lugar",
            "Se uma página não diz se tem um terminal dentro, ele pergunta antes.",
            "Em programa que ele não reconhece, não mexe.",
            "a foto da tela como ela está, também com um gerenciador de senhas",
            "aquela proteção só vale quando ele só olha",
            "Com uma janela da sua lista de privadas à vista, nada é enviado e o Dive avisa.",
            "Para parar, aperte Esc",
            "«Voltar a só olhar»",
        ] {
            assert!(notice.says.contains(part), "{part}");
        }
        assert!(!notice.says.contains("nunca é enviad") && !notice.says.contains("HOW_TO_STOP"));
        for label in [SCROLL_ON, LET_IT] {
            assert!(drawn(label).width < LET_W, "{label}");
        }
    }

    #[test]
    fn the_button_stands_where_the_daemon_is_told() {
        let mut notice = Notice::new("aperte Esc");
        for _ in 0..2 {
            let at = notice.lets_at(560.0, 50.0);
            assert_eq!((at.x, at.width), (82.0, f64::from(LET_W)));
            assert!((at.y + at.height - f64::from(50.0 + notice.height() - PAD)).abs() < 0.01);
            assert!(at.x + at.width + f64::from(GAP + NO_W) <= f64::from((560.0 + WIDTH) * 0.5 - PAD) + 0.01, "beside the other one");
            let before = notice.height();
            notice.stays("Nada mudou: ligue o Dive primeiro, e depois libere.".into());
            assert!(notice.height() >= before);
        }
    }
}
