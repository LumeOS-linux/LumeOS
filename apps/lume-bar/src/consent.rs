// SPDX-License-Identifier: GPL-3.0-or-later
//! The consent card (`lume-consent`): a new device wants to see and control this computer, and who
//! is in front of it says whether it may. One name, «Allow» and «Deny».
//!
//! Only `lume-sidecar` asks, on `$XDG_RUNTIME_DIR/lume-consent.sock` (0600): a line of JSON in,
//! `{"v":1,"name":"Tab S7"}`, and a line out on the same connection, `{"v":1,"answer":"allow"}`.
//! Anything that is not an `allow` is a no; closing the connection withdraws the question.
//!
//! **A program's click does not answer.** The card takes no keyboard. When «Allow» is clicked it
//! asks for it, and lume-comp gives it only to a layer whose last click was the user's
//! (`layer_keys` there: never one of Dive, of libei or of a virtual pointer). The keyboard coming
//! is the proof; without it nothing was allowed. A click on a tablet already let in counts as the
//! user's, and so does `ydotool`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::event::wayland::{Event as WlEvent, LayerEvent};
use cosmic::iced::core::event::PlatformSpecific;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedMargin, IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_keyboard_interactivity,
};
use cosmic::iced::widget::{column, row};
use cosmic::iced::{Alignment, Border, Color, Event as IcedEvent, Length, Limits, Point, Rectangle, Size, Subscription, event, window};
use cosmic::widget::{container, mouse_area, text};
use lume_shell_core::monitors::lume_wm;
use lume_ui::text::Style;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time::timeout;

use crate::surfaces::{BLEED, Screen, kit};
use crate::{Look, Message, WlOutput};

const NAMESPACE: &str = "lume-consent";
/// For an answer; `lume-sidecar` gives up a little later.
const ANSWER: Duration = Duration::from_secs(60);
/// A click counts from this long after the card came: not one meant for what was there.
const HOLD: Duration = Duration::from_millis(700);
/// For lume-comp to give the keyboard, which it does within 500 ms of the click or not at all.
const PROOF: Duration = Duration::from_millis(500);
/// From the keyboard to the yes: a program that clicks again while the card takes the keyboard gets
/// it by that second click, whose press may come right after.
const SETTLE: Duration = Duration::from_millis(120);
const TALK: Duration = Duration::from_secs(2);
const MAX_LINE: u64 = 4096;
const MAX_NAME: usize = 40;

// ---- Who asks ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Allow,
    Deny,
    Timeout,
    Locked,
    /// Another card is up.
    Busy,
    /// Not on lume-comp, or no screen of this computer.
    CannotAsk,
}

#[derive(serde::Deserialize)]
struct Request {
    v: u32,
    name: String,
}

/// A question for the card.
#[derive(Clone)]
pub struct Question {
    id: u64,
    name: String,
    answer: Arc<Mutex<Option<oneshot::Sender<Answer>>>>,
}

impl std::fmt::Debug for Question {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Question({})", self.id)
    }
}

impl Question {
    fn say(&self, answer: Answer) {
        if let Some(tx) = self.answer.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(answer);
        }
    }
}

/// The name a device gives itself, fit to be read: one line, not long, and nothing in it that
/// hides or turns what is around it.
fn clean(name: &str) -> String {
    let hidden = |c: char| {
        matches!(c, '\u{ad}' | '\u{61c}' | '\u{3164}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    let plain: String = name.chars().filter(|c| !hidden(*c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(MAX_NAME).collect::<String>().trim_end().to_string()
}

fn sentence(name: &str) -> String {
    match name {
        "" => "A device with no name wants to see and control this computer".into(),
        name => format!("“{name}” wants to see and control this computer"),
    }
}

/// The program at the other end, unless its file was replaced since it started.
fn program_of(sock: &UnixStream) -> Option<PathBuf> {
    let who = sock.peer_cred().ok()?;
    let exe = std::fs::read_link(format!("/proc/{}/exe", who.pid()?)).ok()?;
    (!exe.to_string_lossy().ends_with(" (deleted)")).then_some(exe)
}

/// Where everything is; the tests have their own.
#[derive(Clone)]
struct Desk {
    socket: PathBuf,
    /// The only program that asks, by its whole path.
    asker: PathBuf,
    on_lume_comp: bool,
    locked: fn() -> bool,
}

impl Desk {
    fn of_this_session() -> Option<Self> {
        let run = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?;
        Some(Self {
            socket: PathBuf::from(run).join("lume-consent.sock"),
            asker: std::env::current_exe().ok()?.with_file_name("lume-sidecar"),
            on_lume_comp: lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp,
            locked: session_locked,
        })
    }
}

/// As lume-comp tells logind.
fn session_locked() -> bool {
    let mut ask = std::process::Command::new("loginctl");
    ask.args(["show-session", "auto", "-p", "LockedHint", "--value"]).stdin(std::process::Stdio::null());
    ask.output().is_ok_and(|o| o.stdout.starts_with(b"yes"))
}

/// Answers whoever asks, until `events` is closed.
async fn serve(desk: Desk, events: mpsc::Sender<Msg>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // Of a bar that ended; a live one is taken over, as the request socket is.
    let _ = std::fs::remove_file(&desk.socket);
    let listener = UnixListener::bind(&desk.socket)?;
    std::fs::set_permissions(&desk.socket, std::fs::Permissions::from_mode(0o600))?;
    let one = Arc::new(Semaphore::new(1));
    loop {
        let sock = tokio::select! {
            got = listener.accept() => got,
            () = events.closed() => return Ok(()),
        };
        let Ok((mut sock, _)) = sock else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        let (desk, events, one) = (desk.clone(), events.clone(), one.clone());
        tokio::spawn(async move {
            let Some(name) = question(&mut sock, &desk).await else {
                log::warn!("consent: a question that is not one, or not of lume-sidecar, was dropped");
                return;
            };
            let answer = match one.try_acquire() {
                Ok(_mine) => ask(&mut sock, &desk, &events, name).await,
                Err(_) => Some(Answer::Busy),
            };
            // None: whoever asked is gone.
            log::info!("consent: answered {answer:?}");
            if let Some(answer) = answer {
                let line = serde_json::json!({ "v": 1, "answer": answer }).to_string() + "\n";
                let _ = timeout(TALK, sock.write_all(line.as_bytes())).await;
            }
        });
    }
}

/// The name in the question on `sock`, if it is one and of the program that asks.
async fn question(sock: &mut UnixStream, desk: &Desk) -> Option<String> {
    if program_of(sock)? != desk.asker {
        return None;
    }
    let mut line = String::new();
    let mut reader = BufReader::new(sock).take(MAX_LINE);
    timeout(TALK, reader.read_line(&mut line)).await.ok()?.ok()?;
    let r: Request = serde_json::from_str(&line).ok()?;
    (r.v == 1).then(|| clean(&r.name))
}

/// Shows the card and waits; `None` when whoever asked is gone.
async fn ask(sock: &mut UnixStream, desk: &Desk, events: &mpsc::Sender<Msg>, name: String) -> Option<Answer> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if !desk.on_lume_comp {
        return Some(Answer::CannotAsk);
    }
    let locked = desk.locked;
    let locked = || async move { tokio::task::spawn_blocking(locked).await.unwrap_or(true) };
    if locked().await {
        return Some(Answer::Locked);
    }
    let (tx, said) = oneshot::channel();
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let q = Question { id, name, answer: Arc::new(Mutex::new(Some(tx))) };
    if events.send(Msg::Ask(q)).await.is_err() {
        return Some(Answer::CannotAsk);
    }
    let mut more = [0u8; 1];
    let answer = tokio::select! {
        biased;
        _ = sock.read(&mut more) => None,
        said = said => Some(said.unwrap_or(Answer::CannotAsk)),
        () = tokio::time::sleep(ANSWER) => Some(Answer::Timeout),
    };
    let _ = events.send(Msg::Over(id)).await;
    match answer {
        // Locked with the card up: nobody was there to say no.
        Some(Answer::Timeout) if locked().await => Some(Answer::Locked),
        other => other,
    }
}

// ---- The card ---------------------------------------------------------------

const WIDTH: f32 = 360.0;
const PAD: f32 = 20.0;
const GAP: f32 = 18.0;
const BUTTON_H: f32 = 36.0;
const BUTTON_GAP: f32 = 12.0;
const INNER: f32 = WIDTH - 2.0 * PAD;
const HINT_GAP: f32 = 8.0;
/// The device tries by itself only for a while.
const HINT: &str = "If this takes a while, open Sidecar again on the device.";

#[derive(Debug, Clone)]
pub enum Msg {
    Ask(Question),
    /// The question ended.
    Over(u64),
    /// The card has a frame out: the wait starts.
    Drawn(window::Id),
    /// Draw again: the wait is over.
    Tick,
    Press(Answer),
    Release(Answer),
    /// The pointer left a button.
    Leave,
    /// lume-comp gave the card the keyboard.
    Keyboard(window::Id),
    /// And no other click came with it.
    Settled(window::Id, u32),
    /// It did not, in time, for that click.
    NoKeyboard(window::Id, u32),
}

struct Up {
    q: Question,
    window: window::Id,
    size: Size,
    /// Whole on the screen since.
    since: Option<Instant>,
    pressed: Option<Answer>,
    proof: Proof,
    clicks: u32,
}

/// Of a click on «Allow».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Proof {
    None,
    /// The keyboard was asked for.
    Asked,
    /// It came.
    Came,
}

/// What a message asks of the layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Nothing,
    /// Ask for the keyboard, for the click of that number.
    Prove(u32),
    /// The keyboard came: a moment for a click that came with it.
    Settle(u32),
    /// Give it back: that click proved nothing.
    Unprove,
    Close,
}

impl Up {
    fn open(&self, now: Instant) -> bool {
        self.since.is_some_and(|s| now.saturating_duration_since(s) >= HOLD)
    }

    fn end(&mut self, answer: Answer) -> Act {
        self.q.say(answer);
        Act::Close
    }

    fn act(&mut self, msg: &Msg, now: Instant) -> Act {
        match msg {
            // Another click while the first one is being proved: a layer that already takes the
            // keyboard gets it by any click, a program's too. Neither counts.
            Msg::Press(_) if self.proof != Proof::None => {
                (self.proof, self.pressed) = (Proof::None, None);
                self.since = Some(now);
                return Act::Unprove;
            }
            Msg::Press(which) => self.pressed = self.open(now).then_some(*which),
            Msg::Leave => self.pressed = None,
            Msg::Release(which) if self.pressed.take() == Some(*which) => {
                if *which != Answer::Allow {
                    return self.end(Answer::Deny);
                }
                self.proof = Proof::Asked;
                self.clicks += 1;
                return Act::Prove(self.clicks);
            }
            Msg::Keyboard(id) if *id == self.window && self.proof == Proof::Asked => {
                self.proof = Proof::Came;
                return Act::Settle(self.clicks);
            }
            Msg::Settled(id, click) if (*id, *click) == (self.window, self.clicks) && self.proof == Proof::Came => {
                return self.end(Answer::Allow);
            }
            Msg::NoKeyboard(id, click) if (*id, *click) == (self.window, self.clicks) && self.proof == Proof::Asked => {
                log::warn!("consent: «Allow» was clicked by a program, and does not count");
                self.proof = Proof::None;
                self.since = Some(now);
                return Act::Unprove;
            }
            _ => {}
        }
        Act::Nothing
    }
}

#[derive(Default)]
pub struct Consent {
    up: Option<Up>,
}

/// The card's size for `name`.
fn size_of(name: &str) -> Size {
    let words = height(&sentence(name), Style::Title3, true) + HINT_GAP + height(HINT, Style::Callout, false);
    Size::new(WIDTH, PAD + words + GAP + BUTTON_H + PAD)
}

/// The height of `s`, wrapped as the card does.
fn height(s: &str, style: Style, bold: bool) -> f32 {
    use cosmic::iced::advanced::text::{self as core, Paragraph as _};
    let line = style.line_height();
    let p = <cosmic::Renderer as core::Renderer>::Paragraph::with_text(core::Text {
        content: s,
        bounds: Size::new(INNER, f32::INFINITY),
        size: cosmic::iced::Pixels(style.size()),
        line_height: core::LineHeight::Absolute(cosmic::iced::Pixels(line)),
        font: if bold { style.font_emphasized() } else { style.font() },
        align_x: core::Alignment::Center,
        align_y: cosmic::iced::alignment::Vertical::Top,
        shaping: core::Shaping::Advanced,
        wrapping: core::Wrapping::WordOrGlyph,
        ellipsize: core::Ellipsize::None,
    });
    p.min_bounds().height.max(line).ceil()
}

impl Consent {
    pub fn update(&mut self, msg: Msg, screens: &[(Screen, WlOutput)]) -> Task<Message> {
        let now = Instant::now();
        match msg {
            Msg::Ask(q) => return self.open(q, screens),
            Msg::Over(id) if self.up.as_ref().is_some_and(|u| u.q.id == id) => return self.close(),
            Msg::Drawn(id) => {
                if let Some(u) = self.up.as_mut().filter(|u| u.window == id && u.since.is_none()) {
                    u.since = Some(now);
                    return after(HOLD, Msg::Tick);
                }
            }
            msg => {
                let Some(u) = &mut self.up else { return Task::none() };
                let id = u.window;
                return match u.act(&msg, now) {
                    Act::Nothing => Task::none(),
                    Act::Prove(click) => set_keyboard_interactivity(id, KeyboardInteractivity::OnDemand)
                        .chain(after(PROOF, Msg::NoKeyboard(id, click))),
                    Act::Settle(click) => after(SETTLE, Msg::Settled(id, click)),
                    Act::Unprove => set_keyboard_interactivity(id, KeyboardInteractivity::None)
                        .chain(after(HOLD, Msg::Tick)),
                    Act::Close => self.close(),
                };
            }
        }
        Task::none()
    }

    fn open(&mut self, q: Question, screens: &[(Screen, WlOutput)]) -> Task<Message> {
        let gone = self.close();
        // A tablet's own screen is not in front of who sits here.
        let here = || screens.iter().filter(|(s, _)| !s.name.starts_with("SIDECAR"));
        let Some((screen, output)) = here().find(|(s, _)| s.focused).or_else(|| here().next()) else {
            q.say(Answer::CannotAsk);
            return gone;
        };
        let size = size_of(&q.name);
        let window = window::Id::unique();
        let layer = get_layer_surface(SctkLayerSurfaceSettings {
            id: window,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::None,
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Output(output.clone()),
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin {
                top: ((screen.height - size.height) / 2.0 - BLEED) as i32,
                right: 0,
                bottom: 0,
                left: ((screen.width - size.width) / 2.0 - BLEED) as i32,
            },
            size: Some((Some((size.width + 2.0 * BLEED) as u32), Some((size.height + 2.0 * BLEED) as u32))),
            exclusive_zone: -1,
            input_zone: Some(vec![Rectangle::new(Point::new(BLEED, BLEED), size)]),
            size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
            ..Default::default()
        });
        self.up = Some(Up { q, window, size, since: None, pressed: None, proof: Proof::None, clicks: 0 });
        gone.chain(layer)
    }

    fn close(&mut self) -> Task<Message> {
        self.up.take().map_or_else(Task::none, |u| destroy_layer_surface(u.window))
    }

    pub fn view(&self, id: window::Id, look: &Look) -> Option<Element<'static, Message>> {
        let u = self.up.as_ref().filter(|u| u.window == id)?;
        Some(card(&u.q.name, u.size, look, u.open(Instant::now())))
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let asked = Subscription::run(stream);
        let Some(u) = &self.up else { return asked };
        let keyboard = event::listen_with(|event, _, _| match event {
            IcedEvent::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Layer(LayerEvent::Focused, _, id))) => {
                Some(Message::Consent(Msg::Keyboard(id)))
            }
            _ => None,
        });
        // `listen_with` leaves `RedrawRequested` out. Only until its first frame.
        let drawn = if u.since.is_none() {
            event::listen_raw(|event, _, id| match event {
                IcedEvent::Window(window::Event::RedrawRequested(_)) => Some(Message::Consent(Msg::Drawn(id))),
                _ => None,
            })
        } else {
            Subscription::none()
        };
        Subscription::batch([asked, keyboard, drawn])
    }
}

fn after(wait: Duration, msg: Msg) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(wait).await;
        Message::Consent(msg)
    })
}

fn stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    use cosmic::iced::futures::SinkExt;
    cosmic::iced::stream::channel(4, async |mut out: cosmic::iced::futures::channel::mpsc::Sender<Message>| {
        let Some(desk) = Desk::of_this_session() else { return };
        let (tx, mut rx) = mpsc::channel(4);
        let hand = async {
            while let Some(msg) = rx.recv().await {
                if out.send(Message::Consent(msg)).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            r = serve(desk, tx) => if let Err(e) = r {
                log::warn!("consent: nothing can be asked: {e}");
            },
            () = hand => {}
        }
    })
}

/// `open`: a click counts by now.
pub fn card(name: &str, size: Size, look: &Look, open: bool) -> Element<'static, Message> {
    let line = |s: String, style: Style, bold: bool, color: Color| {
        text(s.clone())
            .size(style.size())
            .line_height(cosmic::iced::widget::text::LineHeight::Absolute(style.line_height().into()))
            .font(if bold { style.font_emphasized() } else { style.font() })
            .wrapping(cosmic::iced::widget::text::Wrapping::WordOrGlyph)
            .align_x(Alignment::Center)
            .width(INNER)
            .height(height(&s, style, bold))
            .class(cosmic::style::Text::Color(color))
    };
    let title = line(sentence(name), Style::Title3, true, look.fg);
    let hint = line(HINT.into(), Style::Callout, false, look.fg_subtle);
    let words = column![title, hint].spacing(HINT_GAP);
    let buttons = row![
        button("Deny", Answer::Deny, look.accent, look.fg_on_accent, open),
        button("Allow", Answer::Allow, look.button, look.fg, open),
    ]
    .spacing(BUTTON_GAP);
    let inside = container(column![words, buttons].spacing(GAP)).padding(PAD).width(size.width).height(size.height);
    let card: Element<'static, Msg> = kit::card_frame(size.width, 22.0, look, inside.into());
    Element::from(container(card).padding(BLEED).width(Length::Fill).height(Length::Fill)).map(Message::Consent)
}

/// `--preview consent`, with the longest name, before a click counts, and with no name.
pub fn sample(preview: &str, look: &Look) -> Option<Element<'static, Message>> {
    let (name, open) = match preview {
        "consent" => ("Galaxy Tab S7", true),
        "consent-long" => ("Galaxy Tab S10 Ultra de Maria Fernanda C", true),
        "consent-wait" => ("Galaxy Tab S7", false),
        "consent-unnamed" => ("", true),
        _ => return None,
    };
    Some(card(name, size_of(name), look, open))
}

/// Answers only pressed and let go on it; paler while a click does not count yet.
fn button(label: &'static str, which: Answer, bg: Color, fg: Color, open: bool) -> Element<'static, Msg> {
    let pale = move |c: Color| Color { a: if open { c.a } else { c.a * 0.45 }, ..c };
    let label = text(label)
        .size(Style::Body.size())
        .font(Style::Body.font_emphasized())
        .class(cosmic::style::Text::Color(pale(fg)));
    let bg = pale(bg);
    let face = container(label)
        .width((INNER - BUTTON_GAP) / 2.0)
        .height(BUTTON_H)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(bg.into()),
            border: Border { radius: (BUTTON_H / 2.0).into(), ..Default::default() },
            ..Default::default()
        })));
    mouse_area(face).on_press(Msg::Press(which)).on_release(Msg::Release(which)).on_exit(Msg::Leave).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up() -> (Up, oneshot::Receiver<Answer>) {
        let (tx, rx) = oneshot::channel();
        let q = Question { id: 1, name: "Tab".into(), answer: Arc::new(Mutex::new(Some(tx))) };
        let since = Some(Instant::now());
        (Up { q, window: window::Id::unique(), size: Size::ZERO, since, pressed: None, proof: Proof::None, clicks: 0 }, rx)
    }

    fn click(u: &mut Up, which: Answer, now: Instant) -> Act {
        u.act(&Msg::Press(which), now);
        u.act(&Msg::Release(which), now)
    }

    #[test]
    fn allow_is_an_allow_only_with_the_keyboard() {
        let (mut u, mut rx) = up();
        let now = Instant::now() + HOLD;
        assert_eq!(click(&mut u, Answer::Allow, now), Act::Prove(1));
        assert!(rx.try_recv().is_err(), "nothing is proved yet");
        // Another layer's keyboard is not this one's.
        assert_eq!(u.act(&Msg::Keyboard(window::Id::unique()), now), Act::Nothing);
        let id = u.window;
        assert_eq!(u.act(&Msg::Keyboard(id), now), Act::Settle(1));
        assert!(rx.try_recv().is_err());
        assert_eq!(u.act(&Msg::Settled(id, 1), now), Act::Close);
        assert_eq!(rx.try_recv(), Ok(Answer::Allow));
    }

    #[test]
    fn a_programs_click_leaves_the_card_waiting() {
        let (mut u, mut rx) = up();
        let (now, id) = (Instant::now() + HOLD, u.window);
        click(&mut u, Answer::Allow, now);
        assert_eq!(u.act(&Msg::NoKeyboard(id, 1), now), Act::Unprove);
        // The keyboard coming later is of no click.
        assert_eq!(u.act(&Msg::Keyboard(id), now), Act::Nothing);
        assert!(rx.try_recv().is_err());
        // The user can still answer, after the wait; the late word of the first click is nothing.
        assert_eq!(click(&mut u, Answer::Allow, now), Act::Nothing);
        assert_eq!(click(&mut u, Answer::Allow, now + HOLD), Act::Prove(2));
        assert_eq!(u.act(&Msg::NoKeyboard(id, 1), now + HOLD), Act::Nothing);
        assert_eq!(u.act(&Msg::Keyboard(id), now + HOLD), Act::Settle(2));
    }

    /// While it takes the keyboard, a second click of a program would get it: before or after the
    /// bar sees its press.
    #[test]
    fn a_second_click_while_the_first_is_proved_undoes_both() {
        for keyboard_first in [false, true] {
            let (mut u, mut rx) = up();
            let (now, id) = (Instant::now() + HOLD, u.window);
            click(&mut u, Answer::Allow, now);
            if keyboard_first {
                assert_eq!(u.act(&Msg::Keyboard(id), now), Act::Settle(1));
            }
            assert_eq!(u.act(&Msg::Press(Answer::Allow), now), Act::Unprove);
            for late in [Msg::Keyboard(id), Msg::Settled(id, 1), Msg::NoKeyboard(id, 1), Msg::Release(Answer::Allow)] {
                assert_eq!(u.act(&late, now), Act::Nothing, "{late:?}");
            }
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn a_click_too_soon_or_let_go_elsewhere_is_none() {
        let (mut u, mut rx) = up();
        let now = Instant::now();
        assert_eq!(click(&mut u, Answer::Deny, now), Act::Nothing);
        let now = now + HOLD;
        u.act(&Msg::Press(Answer::Deny), now);
        u.act(&Msg::Leave, now);
        assert_eq!(u.act(&Msg::Release(Answer::Deny), now), Act::Nothing);
        u.act(&Msg::Press(Answer::Deny), now);
        assert_eq!(u.act(&Msg::Release(Answer::Allow), now), Act::Nothing);
        assert_eq!(click(&mut u, Answer::Deny, now), Act::Close);
        assert_eq!(rx.try_recv(), Ok(Answer::Deny));
    }

    #[test]
    fn the_name_does_not_write_the_question() {
        assert_eq!(clean("Tab\n\u{202e}S7\u{200b}  Ultra"), "Tab S7 Ultra");
        assert_eq!(clean(&"é".repeat(90)).chars().count(), MAX_NAME);
        assert_eq!(sentence(&clean(" \u{200b}")), "A device with no name wants to see and control this computer");
        assert!(size_of(&"W".repeat(MAX_NAME)).height > size_of("Tab").height);
    }

    struct Bench {
        dir: PathBuf,
        desk: Desk,
        events: mpsc::Receiver<Msg>,
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn bench(tag: &str, change: fn(&mut Desk)) -> Bench {
        let dir = std::env::temp_dir().join(format!("lume-consent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut desk = Desk {
            socket: dir.join("consent.sock"),
            // This very test asks.
            asker: std::env::current_exe().unwrap(),
            on_lume_comp: true,
            locked: || false,
        };
        change(&mut desk);
        let (tx, events) = mpsc::channel(8);
        tokio::spawn(serve(desk.clone(), tx));
        while !desk.socket.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Bench { dir, desk, events }
    }

    impl Bench {
        async fn dial(&self) -> UnixStream {
            let mut s = UnixStream::connect(&self.desk.socket).await.unwrap();
            s.write_all(b"{\"v\":1,\"name\":\"Tab\"}\n").await.unwrap();
            s
        }

        async fn card(&mut self) -> Question {
            match timeout(Duration::from_secs(3), self.events.recv()).await.expect("no card").unwrap() {
                Msg::Ask(q) => q,
                m => panic!("{m:?}"),
            }
        }

        async fn over(&mut self) {
            let m = timeout(Duration::from_secs(3), self.events.recv()).await.expect("the card stays up");
            assert!(matches!(m, Some(Msg::Over(_))), "{m:?}");
        }
    }

    /// Empty when the connection is dropped without one.
    async fn answer(s: UnixStream) -> String {
        let mut line = String::new();
        let _ = BufReader::new(s).read_line(&mut line).await;
        if line.is_empty() {
            return line;
        }
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["v"], 1);
        v["answer"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_question_and_its_answer() {
        use std::os::unix::fs::PermissionsExt;
        let mut b = bench("answer", |_| {}).await;
        assert_eq!(std::fs::metadata(&b.desk.socket).unwrap().permissions().mode() & 0o777, 0o600);
        let s = b.dial().await;
        let q = b.card().await;
        assert_eq!(q.name, "Tab");
        assert_eq!(answer(b.dial().await).await, "busy", "one at a time");
        q.say(Answer::Allow);
        assert_eq!(answer(s).await, "allow");
        b.over().await;
        // Whoever asked gave up: the card goes.
        let s = b.dial().await;
        b.card().await;
        drop(s);
        b.over().await;
    }

    #[tokio::test]
    async fn no_card_for_another_program_a_lock_or_another_compositor() {
        let cases: [(&str, fn(&mut Desk), &str); 3] = [
            ("who", |d| d.asker = "/nowhere/lume-sidecar".into(), ""),
            ("lock", |d| d.locked = || true, "locked"),
            ("comp", |d| d.on_lume_comp = false, "cannot_ask"),
        ];
        for (tag, change, said) in cases {
            let mut b = bench(tag, change).await;
            assert_eq!(answer(b.dial().await).await, said, "{tag}");
            assert!(b.events.try_recv().is_err(), "a card went up: {tag}");
        }
    }
}
