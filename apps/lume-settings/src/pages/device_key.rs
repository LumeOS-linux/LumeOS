//! The sheet in which a phone or tablet gets its own key over the cable
//! (`lume_settings_core::pair_key`): one sheet, whose content goes on with
//! what `lumed` says. It takes nothing for done that was not said to be.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::widget::operate;
use cosmic::iced::advanced::widget::operation::focusable::unfocus;
use cosmic::iced::widget::Stack;
use cosmic::iced::{Alignment, Color, Length, Task};
use cosmic::widget;
use lume_settings_core::devices::PeerDevice;
use lume_settings_core::pair_key::{self, Ask, Stage, Trouble};
use lume_ui::shell::button::Kind;
use lume_ui::text::{self as ui_text, Style};
use serde_json::Value;

use crate::look::Look;
use crate::widgets;

/// How often `lumed` is asked how it stands.
const ASKS: Duration = Duration::from_millis(500);
/// How long the buttons of a step hear nothing: "They Match" is where "Continue" was.
const DEAF: Duration = Duration::from_millis(600);
/// What takes less is not said.
const SAYS: Duration = Duration::from_millis(300);
/// From when on the time that is left is seen.
const HURRY: Duration = Duration::from_secs(30);
/// How often in a row `lumed` may say nothing.
const SILENT_MOST: u32 = 4;

const WIDTH: f32 = 440.0;
/// Between the two halves of the code, over it, and from it to the words.
const HALVES_GAP: f32 = 14.0;
const OVER_CODE: f32 = 20.0;
const UNDER_CODE: f32 = 12.0;
/// Under "Are the Codes the Same?", and between them where they do not go beside each other.
const COMPARES: [&str; 3] = ["Cancel", "They Are Different", "They Match"];
const STACK_GAP: f32 = 8.0;

#[derive(Debug, Clone)]
pub enum Msg {
    /// "Continue" and "Try Again".
    Start,
    /// Are they the same?
    Answer(bool),
    /// "Cancel", "Close", "Done" and Esc.
    Leave,
    Started(u32, Result<Value, String>),
    Stands(u32, Result<Value, String>),
    Answered(u32, bool),
    Nothing,
}

/// What the page has to do about the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    Stays,
    Closes,
}

pub struct Exchange {
    device: String,
    /// "phone" or "tablet".
    kind: String,
    stage: Stage,
    since: Instant,
    /// Which start this is: what is said to one before is not heard.
    number: u32,
    silent: u32,
    /// The answer is on its way.
    answered: bool,
}

/// Counted over all of them: a sheet that was closed may still be answered.
fn next_number() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NUMBERS: AtomicU32 = AtomicU32::new(0);
    NUMBERS.fetch_add(1, Ordering::Relaxed)
}

fn ask(ask: Ask, device: &str) -> impl Future<Output = Result<Value, String>> + Send + use<> {
    let device = device.to_string();
    async move {
        let answer = tokio::task::spawn_blocking(move || pair_key::ask(&ask, &device)).await;
        answer.unwrap_or_else(|e| Err(e.to_string()))
    }
}

/// A start that nobody waits for anymore was heard: it is taken back.
pub fn take_back(device: &str) -> Task<Msg> {
    let cancel = ask(Ask::Cancel, device);
    Task::future(async move {
        let _ = cancel.await;
        Msg::Nothing
    })
}

impl Exchange {
    pub fn new(dev: &PeerDevice) -> Exchange {
        Exchange {
            device: dev.id.clone(),
            kind: dev.kind.clone(),
            stage: Stage::Idle,
            since: Instant::now(),
            number: next_number(),
            silent: 0,
            answered: false,
        }
    }

    pub fn device(&self) -> &str {
        &self.device
    }

    fn go(&mut self, stage: Stage) -> Task<Msg> {
        let is_new = std::mem::discriminant(&stage) != std::mem::discriminant(&self.stage);
        self.stage = stage;
        if !is_new {
            return Task::none();
        }
        self.since = Instant::now();
        self.answered = false;
        // The same place is another button now: it is not to have the keyboard already.
        operate(unfocus::<Msg>()).discard()
    }

    fn status(&self, after: Duration) -> Task<Msg> {
        let (number, status) = (self.number, ask(Ask::Status, &self.device));
        Task::future(async move {
            tokio::time::sleep(after).await;
            Msg::Stands(number, status.await)
        })
    }

    pub fn update(&mut self, msg: Msg) -> (Task<Msg>, After) {
        let task = match msg {
            Msg::Start if self.can_start() => {
                self.number = next_number();
                self.silent = 0;
                let (number, start) = (self.number, ask(Ask::Start, &self.device));
                let start = Task::future(async move { Msg::Started(number, start.await) });
                Task::batch([self.go(Stage::Starting), start])
            }
            Msg::Answer(same) if self.since.elapsed() >= DEAF && !self.answered => match &self.stage {
                Stage::Compare { code, .. } => {
                    let (number, answer) = (self.number, ask(Ask::Answer { code: code.clone(), same }, &self.device));
                    self.answered = true;
                    Task::future(async move {
                        let said = answer.await;
                        Msg::Answered(number, said.is_ok_and(|said| said.get("ok") == Some(&Value::Bool(true))))
                    })
                }
                _ => Task::none(),
            },
            // It may be tried again: nothing was taken for said.
            Msg::Answered(number, heard) if number == self.number => {
                self.answered = heard;
                Task::none()
            }
            Msg::Leave if self.stage == Stage::Finishing => Task::none(),
            Msg::Leave => {
                let back = if self.stage.is_cancelled_by_leaving() { take_back(&self.device) } else { Task::none() };
                return (back, After::Closes);
            }
            Msg::Started(number, answer) if number == self.number => {
                let stage = answer.map_or(Some(Stage::Stopped(Trouble::NoLumed)), |answer| pair_key::started(&answer));
                match stage {
                    Some(stage) => self.go(stage),
                    None => self.status(Duration::ZERO),
                }
            }
            Msg::Stands(number, answer) if number == self.number && self.stage.goes_on() => {
                let stage = answer.map_or(Stage::Stopped(Trouble::NoLumed), |answer| pair_key::stage(&answer));
                if stage == Stage::Stopped(Trouble::NoLumed) && self.silent < SILENT_MOST {
                    self.silent += 1;
                    self.status(ASKS)
                } else {
                    self.silent = 0;
                    // It was begun: with nothing there now, how it ended is not known.
                    let stage = if stage == Stage::Idle {
                        Stage::Stopped(Trouble::Failed { why: "it is gone".into(), unchanged: false })
                    } else {
                        stage
                    };
                    let next = if stage.goes_on() { self.status(ASKS) } else { Task::none() };
                    Task::batch([self.go(stage), next])
                }
            }
            // The sheet it was for is not there.
            Msg::Started(_, Ok(answer)) if pair_key::started(&answer).is_none() => take_back(&self.device),
            _ => Task::none(),
        };
        (task, After::Stays)
    }

    /// The page goes away, and the window perhaps with it.
    pub fn left(&self) {
        if self.stage.is_cancelled_by_leaving() {
            pair_key::cancel_and_go(&self.device);
        }
    }

    fn waits(&self) -> Option<Duration> {
        match &self.stage {
            Stage::Stopped(Trouble::Wait(time)) => Some(time.saturating_sub(self.since.elapsed())),
            _ => None,
        }
    }

    /// Whether there is something to redraw that nobody else says.
    pub fn counts(&self) -> bool {
        self.waits().is_some_and(|left| !left.is_zero())
    }

    fn can_start(&self) -> bool {
        !self.stage.goes_on() && self.waits().is_none_or(|left| left.is_zero())
    }

    pub fn view<'a>(&'a self, shown: f32, look: &Look) -> Element<'a, Msg> {
        let (title, mut words) = match self.waits() {
            // Up, so that it is never sooner than it says.
            Some(left) => {
                let left = Duration::from_secs(left.as_millis().div_ceil(1000) as u64);
                pair_key::words(&Stage::Stopped(Trouble::Wait(left)), &self.kind)
            }
            None => pair_key::words(&self.stage, &self.kind),
        };
        if self.stage == Stage::Starting && self.since.elapsed() < SAYS {
            words.clear();
        }
        // As tall as the tallest most often is: nothing jumps from one step to the next.
        let room = compared("000000", String::new(), None, look.fg, look);
        let body: Element<'a, Msg> = match &self.stage {
            Stage::Compare { code, left } => compared(code, words, Some(*left), look.fg, look),
            Stage::WaitingDevice { code, left } => compared(code, words, Some(*left), look.fg_subtle, look),
            _ => said(words, look),
        };
        let body = Stack::with_children(vec![widget::motion(room).opacity(0.0).into(), body]);
        let button = |label, kind, does: Option<Msg>| widgets::sheet_button(label, kind, does, look);
        let sheet = widgets::question(crate::sections::Section::Devices, title, body, look).width(WIDTH);
        let sheet = match &self.stage {
            Stage::Idle | Stage::Starting => sheet
                .action(button("Cancel", Kind::Neutral, Some(Msg::Leave)))
                .action(button("Continue", Kind::Primary, self.can_start().then_some(Msg::Start))),
            Stage::Compare { .. } => {
                let answer = |same| (!self.answered).then_some(Msg::Answer(same));
                if fits(&COMPARES) {
                    sheet
                        .leading(button(COMPARES[0], Kind::Neutral, Some(Msg::Leave)))
                        .action(button(COMPARES[1], Kind::Neutral, answer(false)))
                        .action(button(COMPARES[2], Kind::Neutral, answer(true)))
                } else {
                    // One over the other: none of them may be cut short.
                    let wide = |label, does| widgets::wide_sheet_button(label, Kind::Neutral, does, look);
                    let all = vec![
                        wide(COMPARES[2], answer(true)),
                        wide(COMPARES[1], answer(false)),
                        wide(COMPARES[0], Some(Msg::Leave)),
                    ];
                    sheet.action(widget::column::with_children(all).spacing(STACK_GAP).width(Length::Fill))
                }
            }
            Stage::WaitingDevice { .. } => sheet.action(button("Cancel", Kind::Neutral, Some(Msg::Leave))),
            Stage::Finishing => sheet,
            Stage::Done => sheet.action(button("Done", Kind::Primary, Some(Msg::Leave))),
            Stage::Different { closed: true } | Stage::UnknownKey => {
                sheet.action(button("Close", Kind::Primary, Some(Msg::Leave)))
            }
            Stage::Different { .. } | Stage::Stopped(_) => sheet
                .action(button("Close", Kind::Neutral, Some(Msg::Leave)))
                .action(button("Try Again", Kind::Primary, self.can_start().then_some(Msg::Start))),
        };
        // A press beside it is no answer.
        widgets::sheet(sheet, None, shown, look)
    }

    /// For the pictures: as it stands at `which`, with a code of nobody.
    #[cfg(test)]
    pub(crate) fn at(kind: &str, which: &str) -> Exchange {
        let code = || "048217".to_string();
        let stage = match which {
            "preparando" => Stage::Starting,
            "comparar" => Stage::Compare { code: code(), left: Duration::from_secs(96) },
            "comparar-fim" => Stage::Compare { code: code(), left: Duration::from_secs(18) },
            "falta" => Stage::WaitingDevice { code: code(), left: Duration::from_secs(70) },
            "gravando" => Stage::Finishing,
            "pronto" => Stage::Done,
            "diferentes" => Stage::Different { closed: true },
            "desconhecida" => Stage::UnknownKey,
            "quase" => Stage::Stopped(Trouble::Unfinished),
            "sem-cabo" => Stage::Stopped(Trouble::NoCable),
            "espera" => Stage::Stopped(Trouble::Wait(Duration::from_secs(5))),
            _ => Stage::Idle,
        };
        let since = Instant::now().checked_sub(Duration::from_secs(1)).unwrap_or_else(Instant::now);
        Exchange { device: "p1".into(), kind: kind.into(), stage, since, number: next_number(), silent: 0, answered: false }
    }
}

/// Whether these buttons are in one row whole.
fn fits(labels: &[&str]) -> bool {
    let set = lume_ui::tokens::now();
    let m = lume_ui::shell::button::Size::Large.measures(set);
    let font = cosmic::iced::Font { weight: Style::Body.emphasized_weight(), ..Style::Body.font() };
    let words: f32 = labels.iter().map(|label| ui_text::width(label, font, ui_text::px(m.text)) + 2.0 * m.pad_x).sum();
    words + labels.len() as f32 * set.dialog.button_gap <= WIDTH - 2.0 * set.dialog.pad
}

fn said<'a>(words: String, look: &Look) -> Element<'a, Msg> {
    widgets::styled::<Msg>(words, Style::Body, false, look.fg_subtle).width(Length::Fill).into()
}

/// The code, what to do with it, and the time that is left when it is short:
/// there is always room for that.
fn compared<'a>(code: &str, words: String, left: Option<Duration>, ink: Color, look: &Look) -> Element<'a, Msg> {
    let (one, two) = code.split_at_checked(3).unwrap_or((code, ""));
    let half = |figures: &str| {
        let font = cosmic::iced::Font { weight: Style::KeySign.emphasized_weight(), ..Style::KeySign.font() };
        ui_text::text(figures.to_string(), Style::KeySign)
            .font(ui_text::tabular(font))
            .class(cosmic::style::Text::Color(ink))
    };
    let code = widget::row::with_children(vec![half(one).into(), half(two).into()]).spacing(HALVES_GAP);
    let left = left.filter(|left| *left <= HURRY).map(|left| format!("0:{:02} left", left.as_secs()));
    let words = if words.is_empty() { "\u{a0}".to_string() } else { words };
    widget::column::with_children(vec![
        widget::Space::new().height(OVER_CODE).into(),
        widget::container(code).center_x(Length::Fill).into(),
        widget::Space::new().height(UNDER_CODE).into(),
        said(words, look),
        said(left.unwrap_or_else(|| "\u{a0}".into()), look),
    ])
    .align_x(Alignment::Center)
    .width(Length::Fill)
    .into()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ok(data: Value) -> Result<Value, String> {
        Ok(json!({"ok": true, "data": data}))
    }

    fn stands(x: &mut Exchange, data: Value) {
        let _ = x.update(Msg::Stands(x.number, ok(data)));
    }

    fn compares(code: &str) -> Value {
        json!({"phase": "compare", "code": code, "seconds_left": 100})
    }

    fn older(x: &mut Exchange) {
        x.since = Instant::now().checked_sub(DEAF * 2).unwrap();
    }

    #[test]
    fn a_press_meant_for_the_step_before_says_nothing() {
        let mut x = Exchange::at("phone", "começo");
        let _ = x.update(Msg::Start);
        assert_eq!(x.stage, Stage::Starting);
        stands(&mut x, compares("111222"));
        let _ = x.update(Msg::Answer(true));
        assert!(!x.answered, "too soon");
        older(&mut x);
        // The time goes on, and it is the same step.
        stands(&mut x, compares("111222"));
        let _ = x.update(Msg::Answer(true));
        assert!(x.answered);
        // It was not heard: it can be said again.
        let _ = x.update(Msg::Answered(x.number, false));
        assert!(!x.answered && matches!(x.stage, Stage::Compare { .. }));
    }

    #[test]
    fn the_answers_are_beside_each_other_only_where_they_are_whole() {
        if !widgets::nevoa() {
            return;
        }
        let was = ui_text::scale();
        ui_text::set_scale(1.0);
        assert!(fits(&COMPARES));
        ui_text::set_scale(1.4);
        assert!(!fits(&COMPARES));
        ui_text::set_scale(was);
    }

    #[test]
    fn leaving_closes_it_at_every_step_but_while_the_key_is_kept() {
        for which in ["começo", "preparando", "comparar", "falta", "pronto", "diferentes", "desconhecida", "quase", "sem-cabo"] {
            let mut x = Exchange::at("phone", which);
            assert_eq!(x.update(Msg::Leave).1, After::Closes, "{which}");
        }
        assert_eq!(Exchange::at("phone", "gravando").update(Msg::Leave).1, After::Stays);
    }

    #[test]
    fn what_is_said_to_another_is_not_heard_and_silence_is_no_success() {
        let mut x = Exchange::at("phone", "começo");
        let _ = x.update(Msg::Start);
        let before = x.number;
        let _ = x.update(Msg::Stands(before.wrapping_sub(1), ok(json!({"phase": "done"}))));
        assert_eq!(x.stage, Stage::Starting);
        for _ in 0..SILENT_MOST {
            let _ = x.update(Msg::Stands(before, Err("timed out".into())));
            assert_eq!(x.stage, Stage::Starting);
        }
        let _ = x.update(Msg::Stands(before, Err("timed out".into())));
        assert_eq!(x.stage, Stage::Stopped(Trouble::NoLumed));
        // Begun again, and lumed started anew meanwhile.
        let _ = x.update(Msg::Start);
        stands(&mut x, json!({"phase": "idle"}));
        assert!(matches!(x.stage, Stage::Stopped(Trouble::Failed { unchanged: false, .. })));
    }

    #[test]
    fn it_does_not_start_before_the_wait_is_over() {
        let mut x = Exchange::at("phone", "espera");
        assert!(x.counts() && !x.can_start());
        let _ = x.update(Msg::Start);
        assert!(matches!(x.stage, Stage::Stopped(Trouble::Wait(_))));
        x.since = Instant::now().checked_sub(Duration::from_secs(6)).unwrap();
        assert!(!x.counts() && x.can_start());
    }
}
