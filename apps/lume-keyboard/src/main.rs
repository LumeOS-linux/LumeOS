// SPDX-License-Identifier: GPL-3.0-only

//! `lume-keyboard`: LumeOS's on-screen keyboard. It floats over everything on
//! the popups' glass, takes no focus, and types through lume-comp.
//!
//! - lume-comp decides when it shows (`lume_wm::osk`), starts it by its D-Bus
//!   name (`org.lumeos.Keyboard`) the first time it is wanted and puts what is
//!   typed in the app that has the focus. The keyboard draws
//!   (`lume_keyboard_core`) and remembers its size and place on each output.
//! - It opens there, or on the other side when that covers the text cursor;
//!   the handle on its top moves it (lume-comp does, with the finger).
//! - What is typed goes straight to lume-comp: never kept, never logged. An
//!   emoji is remembered as a recent only where the field is known not to be
//!   a secret.
//! - Put away: no surface, no timer, asleep on its socket. Up and untouched:
//!   no frame.

mod place;

use std::cell::RefCell;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;
use cosmic::iced::core::event::PlatformSpecific;
use cosmic::iced::core::event::wayland::{Event as WlEvent, LayerEvent, OutputEvent};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedMargin, IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_input_zone,
};
use cosmic::iced::platform_specific::shell::commands::motion::{self, Curve, Look as SurfaceLook, Motion};
use cosmic::iced::{Color, Event, Limits, Point, Rectangle, Size, Subscription, Vector, event, window};
use cosmic::{Application, Element, executor};
use lume_keyboard_core::look::Look;
use lume_keyboard_core::board::Pointer;
use lume_keyboard_core::{Board, Field, Modifier, Modifiers, Output, Size as Sizes};
use lume_ui::anim;
use lume_ui::palette::Palette;
use lume_wm::osk::{self, Link, Mod, NAMESPACE, News, OskState};
use tokio::sync::mpsc;

use crate::place::Memory;

const BUS_NAME: &str = "org.lumeos.Keyboard";

/// Around the card, for its shadow; on top for the accents, too.
const AIR: f32 = 36.0;
const AIR_TOP: f32 = 60.0;
const AIR_BOTTOM: f32 = 40.0;

/// The way in and out: it dissolves and comes up this far.
const RISE: f32 = 12.0;
/// From one size, or place, to the other: gone in this, then in as ever.
const SWITCH: u64 = anim::FLOOR_MS;
/// How long the screen asked for has to turn up before another one will do.
const SETTLE: Duration = Duration::from_millis(300);

const SHOWN: SurfaceLook = SurfaceLook::new().opacity(1.0).offset(Vector::new(0.0, 0.0));
const BELOW: SurfaceLook = SurfaceLook::new().opacity(0.0).offset(Vector::new(0.0, RISE));
const GONE: SurfaceLook = SurfaceLook::new().opacity(0.0);

/// What lume-comp says, for the subscription.
static INBOX: Mutex<Option<mpsc::UnboundedReceiver<News>>> = Mutex::new(None);

#[derive(Debug, Clone)]
enum Message {
    News(News),
    /// What happened on the keyboard. Prints without what was typed.
    Board(Output),
    Output(OutputEvent, WlOutput),
    /// The compositor took a surface away.
    Done(window::Id),
    /// The surface of that departure is to go, and maybe another to come in
    /// its place.
    Left(u64),
    /// The screens had time to be told, or to go.
    Settled(u64),
    /// Where the surface ended up after it was dragged.
    Dragged(window::Id, Option<lume_wm::WmLayerGeometry>),
    Recents(Vec<String>),
    FontKnown,
    Theme(Box<Palette>),
    Tone(lume_wm::ToneNews),
    Frame,
}

struct Screen {
    output: WlOutput,
    name: Option<String>,
    size: Option<Size>,
}

/// The keyboard on the screen.
struct Surface {
    id: window::Id,
    output: String,
    /// The card on its output.
    at: Point,
}

/// A surface on its way out.
struct Leaving {
    surface: Surface,
    /// Which departure: a surface may turn around, and leave again.
    nth: u64,
    /// What comes in its place: a size, and where.
    then: Option<(String, Sizes, Point)>,
}

struct App {
    core: Core,
    link: Link,
    palette: Palette,
    board: RefCell<Board>,
    screens: Vec<Screen>,
    memory: Memory,
    state: OskState,
    surface: Option<Surface>,
    leaving: Option<Leaving>,
    departures: u64,
    /// The [`Message::Settled`] on its way, and how many there were.
    settling: Option<u64>,
    settles: u64,
    /// settings.json `shell_animations`, as it was when it opened.
    animated: bool,
}

fn chain(tasks: Vec<Task<Message>>) -> Task<Message> {
    tasks.into_iter().reduce(Task::chain).unwrap_or_else(Task::none)
}

/// Where the card is on its surface.
fn on_surface(size: Sizes) -> Rectangle {
    place::card(size, Point::new(AIR, AIR_TOP))
}

impl App {
    fn look(&self) -> Palette {
        lume_ui::tone::look_for(NAMESPACE, &self.palette).unwrap_or(self.palette)
    }

    fn size(&self) -> Sizes {
        self.board.borrow().size()
    }

    /// The screen lume-comp asks for, else the one it is on, else any, with
    /// its name and its size.
    fn screen(&self) -> Option<(&Screen, &str, Size)> {
        let known = |s: &'_ Screen| s.name.is_some() && s.size.is_some();
        let named = |name: &str| self.screens.iter().find(|s| s.name.as_deref() == Some(name) && known(s));
        let screen = self
            .state
            .output
            .as_deref()
            .and_then(named)
            .or_else(|| self.surface.as_ref().and_then(|s| named(&s.output)))
            .or_else(|| self.screens.iter().find(|s| known(s)))?;
        Some((screen, screen.name.as_deref()?, screen.size?))
    }

    fn screen_size(&self, output: &str) -> Option<Size> {
        self.screens.iter().find(|s| s.name.as_deref() == Some(output))?.size
    }

    /// The screen lume-comp asks for is not known (yet).
    fn waits_for_screen(&self) -> bool {
        self.screens.is_empty() || self.state.output.as_deref().is_some_and(|name| self.screen_size(name).is_none())
    }

    fn settle(&mut self) -> Task<Message> {
        // Nothing to wait for: put away it has no timer.
        if !self.state.show || self.settling.is_some() {
            return Task::none();
        }
        self.settles += 1;
        let nth = self.settles;
        self.settling = Some(nth);
        cosmic::task::future(async move {
            tokio::time::sleep(SETTLE).await;
            Message::Settled(nth)
        })
    }

    /// The text cursor, on the output `on`.
    fn cursor(&self, on: &str) -> Option<Rectangle> {
        if self.state.output.as_deref() != Some(on) {
            return None;
        }
        self.state.cursor.map(|c| Rectangle {
            x: c.x as f32,
            y: c.y as f32,
            width: c.width.max(1.0) as f32,
            height: c.height.max(1.0) as f32,
        })
    }

    fn field(&self) -> Field {
        Field { secret: self.state.secret(), numbers: self.state.numbers() }
    }

    fn moves(&self) -> bool {
        self.animated && motion::is_supported()
    }

    /// lume-comp wants it shown.
    fn show(&mut self) -> Task<Message> {
        self.show_on(false)
    }

    /// [`App::show`], on any screen once they `settled`.
    fn show_on(&mut self, settled: bool) -> Task<Message> {
        let field = self.field();
        if let Some(surface) = &self.surface {
            // Up already: another field, maybe on another screen or under it.
            self.board.borrow_mut().set_field(field);
            let id = surface.id;
            let (at, output) = (surface.at, surface.output.clone());
            let Some((_, wanted, screen)) = self.screen() else { return Task::none() };
            let to = if wanted == output {
                let size = self.size();
                let to = place::clear_of(size, at, screen, self.cursor(&output));
                (to != at).then_some((output, size, to))
            } else {
                let (size, at) = self.memory.on(wanted, screen);
                Some((wanted.to_string(), size, place::clear_of(size, at, screen, self.cursor(wanted))))
            };
            return match to {
                Some(to) => self.replace(to),
                // A popover it had is gone with the last field.
                None => set_input_zone(id, Some(vec![on_surface(self.size())])),
            };
        }
        if let Some((output, size, at)) = self.leaving.as_ref().and_then(|l| l.then.clone()) {
            // On its way to another place: with the new field when it is there,
            // and clear of it.
            self.board.borrow_mut().set_field(field);
            let Some((_, wanted, screen)) = self.screen() else { return Task::none() };
            let (size, at) = if wanted == output { (size, at) } else { self.memory.on(wanted, screen) };
            let at = place::clear_of(size, at, screen, self.cursor(wanted));
            let then = Some((wanted.to_string(), size, at));
            if let Some(l) = &mut self.leaving {
                l.then = then;
            }
            return Task::none();
        }
        // Just started, the screens come one by one: that one, or any after a
        // while.
        if self.waits_for_screen() && !settled {
            return self.settle();
        }
        let Some((_, output, screen)) = self.screen() else { return Task::none() };
        let output = output.to_string();
        let (size, at) = self.memory.on(&output, screen);
        let at = place::clear_of(size, at, screen, self.cursor(&output));
        self.animated = anim::read_shell_animations();
        self.palette = lume_ui::theme::current();
        // Back before it was gone: it turns around.
        if let Some(Leaving { surface, .. }) = self.leaving.take() {
            if surface.output == output && surface.at == at && self.size() == size && self.moves() {
                let id = surface.id;
                self.board.borrow_mut().set_field(field);
                self.surface = Some(surface);
                let back = Motion::to(SHOWN).over(anim::ms(anim::SLOW), Curve::Settle);
                return Task::batch([
                    set_input_zone(id, Some(vec![on_surface(size)])),
                    motion::surface_motion(id, back).discard(),
                ]);
            }
            let gone = destroy_layer_surface(surface.id);
            return gone.chain(self.open(output, size, at));
        }
        let mut tasks = vec![self.open(output, size, at)];
        tasks.push(cosmic::task::future(async { Message::Recents(names(lume_emoji::recents::load().await)) }));
        if !lume_emoji::font::resolve_fast() {
            tasks.push(cosmic::task::future(async {
                let _ = tokio::task::spawn_blocking(lume_emoji::font::resolve).await;
                Message::FontKnown
            }));
        }
        Task::batch(tasks)
    }

    /// A new surface with the card at `at` on `output`.
    fn open(&mut self, output: String, size: Sizes, at: Point) -> Task<Message> {
        let Some(on) = self.screens.iter().find(|s| s.name.as_deref() == Some(output.as_str())) else {
            return Task::none();
        };
        let on = on.output.clone();
        let field = self.field();
        {
            let mut board = self.board.borrow_mut();
            board.set_animated(self.animated);
            board.set_size(size);
            board.set_field(field);
        }
        let card = lume_keyboard_core::size(size);
        let (w, h) = ((card.width + 2.0 * AIR).ceil(), (card.height + AIR_TOP + AIR_BOTTOM).ceil());
        let id = window::Id::unique();
        self.surface = Some(Surface { id, output, at });
        let mut tasks: Vec<Task<Message>> = vec![get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::None,
            input_zone: Some(vec![on_surface(size)]),
            // Its margins are its place: lume-comp moves it by them.
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Output(on),
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin { top: (at.y - AIR_TOP) as i32, left: (at.x - AIR) as i32, ..IcedMargin::default() },
            size: Some((Some(w as u32), Some(h as u32))),
            exclusive_zone: -1,
            size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(w).max_height(h),
        })];
        if motion::is_supported() {
            // With the animations off a short fade stays, and nothing moves.
            let from = if self.animated { BELOW } else { GONE.offset(Vector::new(0.0, 0.0)) };
            let over = anim::ms(anim::open_ms(anim::SLOW, self.animated));
            let come = Motion::to(SHOWN).from(from).over(over, Curve::Settle).with_frame();
            tasks.push(motion::surface_motion(id, come).discard());
        }
        chain(tasks)
    }

    /// The surface leaves in `ms`, `then` something in its place or nothing.
    fn leave(&mut self, to: SurfaceLook, ms: u64, then: Option<(String, Sizes, Point)>) -> Task<Message> {
        let Some(surface) = self.surface.take() else { return Task::none() };
        self.board.borrow_mut().let_go();
        let id = surface.id;
        self.departures += 1;
        let nth = self.departures;
        self.leaving = Some(Leaving { surface, nth, then });
        if ms == 0 || !motion::is_supported() {
            return self.left(nth);
        }
        Task::batch([
            // Nothing on it answers any more: what is under it does.
            set_input_zone(id, Some(Vec::new())),
            motion::surface_motion(id, Motion::to(to).over(anim::ms(ms), Curve::InOutQuad)).discard(),
            // Whether or not the motion says it arrived.
            cosmic::task::future(async move {
                tokio::time::sleep(anim::ms(ms + 10)).await;
                Message::Left(nth)
            }),
        ])
    }

    fn replace(&mut self, to: (String, Sizes, Point)) -> Task<Message> {
        self.leave(GONE, anim::exit_ms(SWITCH, self.animated), Some(to))
    }

    fn hide(&mut self) -> Task<Message> {
        self.settling = None;
        if let Some(l) = &mut self.leaving {
            l.then = None;
        }
        self.leave(BELOW, anim::exit_ms(anim::EXIT, self.animated), None)
    }

    /// The surface of the `nth` departure is gone from sight.
    fn left(&mut self, nth: u64) -> Task<Message> {
        let Some(l) = self.leaving.take_if(|l| l.nth == nth) else { return Task::none() };
        let gone = destroy_layer_surface(l.surface.id);
        match l.then {
            // Its screen went away meanwhile: on another one.
            Some((output, ..)) if self.screen_size(&output).is_none() => {
                self.is_away();
                gone.chain(self.settle())
            }
            Some((output, size, at)) => gone.chain(self.open(output, size, at)),
            None => {
                self.is_away();
                // Wanted again meanwhile, on a screen that was not there.
                if self.state.show { gone.chain(self.show()) } else { gone }
            }
        }
    }

    /// Nothing of it is on the screen.
    fn is_away(&mut self) {
        self.board.borrow_mut().clear();
        // It opens again in the shell's tone, as lume-comp's glass.
        lume_ui::tone::forget(NAMESPACE);
    }

    fn remember(&mut self) -> Task<Message> {
        let Some(s) = &self.surface else { return Task::none() };
        let place = place::Place::of(self.size(), s.at);
        let output = s.output.clone();
        self.keep(output, place)
    }

    fn keep(&mut self, output: String, place: place::Place) -> Task<Message> {
        if self.memory.outputs.insert(output, place) == Some(place) {
            return Task::none();
        }
        let memory = self.memory.clone();
        cosmic::iced::Task::future(async move {
            let saved = tokio::task::spawn_blocking(move || Memory::path().map(|p| memory.save(&p))).await;
            if let Ok(Some(Err(e))) = saved {
                log::warn!("the keyboard's place is not remembered: {e}");
            }
        })
        .discard()
    }

    fn on_board(&mut self, o: Output) -> Task<Message> {
        match o {
            Output::Text(t) => self.link.text(t.as_str()),
            Output::Key(key, mods) => self.link.key(&key.name(), &mods_of(mods)),
            Output::Picked(emoji) => return cosmic::task::future(remember_emoji(emoji)),
            Output::Dismiss => {
                self.link.dismiss();
                self.state.show = false;
                return self.hide();
            }
            Output::ToggleSize => {
                let Some(s) = &self.surface else { return Task::none() };
                let Some(screen) = self.screen_size(&s.output) else { return Task::none() };
                let (size, output) = (self.size(), s.output.clone());
                let to = size.other();
                if !place::fits(to, screen) {
                    return Task::none();
                }
                let at = place::resized(place::card(size, s.at), to, screen);
                let kept = self.keep(output.clone(), place::Place::of(to, at));
                return Task::batch([kept, self.replace((output, to, at))]);
            }
            Output::DragStart(by) => {
                // All of the card, and a little air, stays on the screen.
                let keep = on_surface(self.size()).expand(place::EDGE);
                let keep = lume_wm::WmLayerKeep {
                    x: keep.x as i32,
                    y: keep.y as i32,
                    width: keep.width.ceil() as i32,
                    height: keep.height.ceil() as i32,
                };
                let finger = match by {
                    Pointer::Mouse => None,
                    Pointer::Finger(id) => Some(id as i32),
                };
                self.link.follow(keep, finger);
            }
            Output::DragEnd => {
                let Some(id) = self.surface.as_ref().map(|s| s.id) else { return Task::none() };
                let link = self.link.clone();
                return cosmic::task::future(async move {
                    let geometry = link.geometry().await;
                    if let Err(e) = &geometry {
                        log::warn!("where the keyboard is: {e}");
                    }
                    Message::Dragged(id, geometry.ok())
                });
            }
            Output::Popover(popover) => {
                if let Some(s) = &self.surface {
                    let mut zone = vec![on_surface(self.size())];
                    zone.extend(popover.map(|p| p + Vector::new(AIR, AIR_TOP)));
                    return set_input_zone(s.id, Some(zone));
                }
            }
        }
        Task::none()
    }

    fn on_news(&mut self, news: News) -> Task<Message> {
        match news {
            News::State(state) => {
                self.state = state;
                if self.state.show { self.show() } else { self.hide() }
            }
            News::Gone => {
                self.state = OskState::default();
                self.hide()
            }
        }
    }

    fn on_output(&mut self, event: OutputEvent, output: WlOutput) -> Task<Message> {
        let info = match event {
            OutputEvent::Created(info) => info,
            OutputEvent::InfoUpdate(info) => Some(info),
            OutputEvent::Removed => {
                self.screens.retain(|s| s.output != output);
                return Task::none();
            }
        };
        if !self.screens.iter().any(|s| s.output == output) {
            self.screens.push(Screen { output: output.clone(), name: None, size: None });
        }
        if let (Some(info), Some(s)) = (info, self.screens.iter_mut().find(|s| s.output == output)) {
            s.name = info.name.clone();
            s.size = info.logical_size.map(|(w, h)| Size::new(w as f32, h as f32));
        }
        // Wanted before there was a screen to be on.
        if self.state.show && self.surface.is_none() && self.leaving.is_none() {
            return self.show();
        }
        // The screen under it is another size now: never off it.
        if let Some(s) = &self.surface
            && let Some(screen) = self.screen_size(&s.output)
        {
            let size = if place::fits(self.size(), screen) { self.size() } else { Sizes::Compact };
            let at = place::on_screen(size, s.at, screen);
            if at != s.at || size != self.size() {
                let output = s.output.clone();
                return self.replace((output, size, at));
            }
        }
        Task::none()
    }
}

fn names(recents: Vec<lume_emoji::recents::Recent>) -> Vec<String> {
    recents.into_iter().map(|r| r.e).collect()
}

/// Puts an emoji first among the recents, in the file the bar's picker reads
/// too. One at a time: two in a row must not read the same file.
async fn remember_emoji(emoji: lume_keyboard_core::Typed) -> Message {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let mut recents = lume_emoji::recents::load().await;
    let e = emoji.as_str();
    lume_emoji::recents::record(&mut recents, e, lume_emoji::name_of(e).unwrap_or_default());
    lume_emoji::recents::save(&recents).await;
    Message::Recents(names(recents))
}

fn mods_of(mods: Modifiers) -> Vec<Mod> {
    mods.list()
        .map(|m| match m {
            Modifier::Ctrl => Mod::Ctrl,
            Modifier::Alt => Mod::Alt,
            Modifier::Super => Mod::Super,
            Modifier::Shift => Mod::Shift,
        })
        .collect()
}

impl Application for App {
    type Executor = executor::Default;
    type Flags = Link;
    type Message = Message;

    const APP_ID: &'static str = BUS_NAME;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, link: Link) -> (Self, Task<Message>) {
        let app = App {
            core,
            link,
            palette: lume_ui::theme::current(),
            board: RefCell::new(Board::default()),
            screens: Vec::new(),
            memory: Memory::path().map(|p| Memory::load(&p)).unwrap_or_default(),
            state: OskState::default(),
            surface: None,
            leaving: None,
            departures: 0,
            settling: None,
            settles: 0,
            animated: true,
        };
        (app, Task::none())
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run(inbox_stream),
            event::listen_with(|ev, _, _| match ev {
                Event::PlatformSpecific(PlatformSpecific::Wayland(ev)) => match ev {
                    WlEvent::Output(e, output) => Some(Message::Output(e, output)),
                    WlEvent::Layer(LayerEvent::Done, _, id) => Some(Message::Done(id)),
                    _ => None,
                },
                _ => None,
            }),
        ];
        // Only while it is up: lume-comp tells every change of its windows on
        // the tones' connection.
        if self.surface.is_some() || self.leaving.is_some() {
            subs.push(Subscription::run(tone_stream));
            subs.push(lume_ui::theme::subscription().map(|p| Message::Theme(Box::new(p))));
            if lume_ui::tone::turning() {
                subs.push(window::frames().map(|_| Message::Frame));
            }
        }
        Subscription::batch(subs)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::News(news) => self.on_news(news),
            Message::Board(o) => self.on_board(o),
            Message::Output(event, output) => self.on_output(event, output),
            Message::Done(id) => {
                if self.leaving.take_if(|l| l.surface.id == id).is_some() {
                    self.is_away();
                }
                if self.surface.take_if(|s| s.id == id).is_some() {
                    self.is_away();
                }
                if self.surface.is_some() {
                    return Task::none();
                }
                // Its screen went away, and is told to be gone only after. On
                // another one then, if it is wanted.
                self.settle()
            }
            Message::Left(nth) => self.left(nth),
            Message::Settled(nth) => {
                if self.settling.take_if(|n| *n == nth).is_none() {
                    return Task::none();
                }
                if self.state.show && self.surface.is_none() && self.leaving.is_none() {
                    return self.show_on(true);
                }
                Task::none()
            }
            Message::Dragged(id, geometry) => {
                // Not where another one was: that is on its way out.
                let Some(s) = self.surface.as_mut().filter(|s| s.id == id) else { return Task::none() };
                let Some(g) = geometry else { return Task::none() };
                s.at = Point::new(g.x as f32 + AIR, g.y as f32 + AIR_TOP);
                s.output = g.output;
                self.remember()
            }
            Message::Recents(r) => {
                self.board.borrow_mut().set_recents(r);
                Task::none()
            }
            Message::Theme(p) => {
                self.palette = *p;
                Task::none()
            }
            Message::Tone(lume_wm::ToneNews::Tone(t)) => {
                lume_ui::tone::set(&t.namespace, t.dark, Duration::from_millis(t.fade_ms));
                Task::none()
            }
            Message::Tone(lume_wm::ToneNews::Material(has)) => {
                lume_ui::tone::forget_all();
                if lume_ui::tone::confirm(has) {
                    self.palette = lume_ui::theme::current();
                }
                Task::none()
            }
            Message::FontKnown | Message::Frame => Task::none(),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        cosmic::iced::widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        let up = self.surface.as_ref().is_some_and(|s| s.id == id);
        let leaving = self.leaving.as_ref().is_some_and(|l| l.surface.id == id);
        if !up && !leaving {
            return cosmic::iced::widget::Space::new().into();
        }
        let keyboard = lume_keyboard_core::keyboard(&self.board, Look::new(&self.look()), Message::Board);
        cosmic::iced::widget::container(keyboard)
            .padding(cosmic::iced::Padding { top: AIR_TOP, right: 0.0, bottom: 0.0, left: AIR })
            .into()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        let look = self.look();
        Some(cosmic::iced::theme::Style { background_color: Color::TRANSPARENT, text_color: look.fg, icon_color: look.fg })
    }

    fn system_theme_update(&mut self, _keys: &[&'static str], _new: &cosmic::cosmic_theme::Theme) -> Task<Message> {
        Task::none()
    }
}

fn inbox_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let rx = INBOX.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(mut rx) = rx else { return std::future::pending().await };
        while let Some(news) = rx.recv().await {
            if out.send(Message::News(news)).await.is_err() {
                return;
            }
        }
    })
}

fn tone_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut news = lume_wm::lume_comp::subscribe_popup_tones();
        while let Some(n) = news.recv().await {
            // Another popup's: it would be drawn again for nothing.
            if matches!(&n, lume_wm::ToneNews::Tone(t) if t.namespace != NAMESPACE) {
                continue;
            }
            if out.send(Message::Tone(n)).await.is_err() {
                return;
            }
        }
    })
}

/// No core dump: it would hold what was typed last. The process stays
/// readable to its own user (`PR_SET_DUMPABLE`), unlike the password prompt's:
/// lume-comp reads `/proc/<pid>/exe` to know this is the keyboard, and could
/// not.
fn harden() {
    let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &none) } != 0 {
        log::warn!("could not turn core dumps off");
    }
}

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    // Whatever `RUST_LOG` says: at `trace` the text is told as it is drawn, and
    // the accents of a key are drawn when it is held.
    log::set_max_level(log::max_level().min(log::LevelFilter::Info));
    harden();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("lume-keyboard {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("lume-keyboard: {e}");
            std::process::exit(1);
        }
    };
    // The name first: there is one keyboard, and lume-comp starts it by it.
    let bus = rt.block_on(async { zbus::connection::Builder::session()?.name(BUS_NAME)?.build().await });
    let bus = match bus {
        Ok(bus) => bus,
        Err(e) => {
            eprintln!("lume-keyboard: cannot be {BUS_NAME}: {e}");
            std::process::exit(1);
        }
    };
    let (link, news) = rt.block_on(async { osk::connect() });
    *INBOX.lock().unwrap_or_else(PoisonError::into_inner) = Some(news);

    let settings = lume_ui::settings(Settings::default().no_main_window(true).exit_on_close(false).transparent(true));
    let result = cosmic::app::run::<App>(settings, link);
    drop(bus);
    drop(rt);
    result
}
