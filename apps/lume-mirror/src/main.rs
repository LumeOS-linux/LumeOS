// SPDX-License-Identifier: GPL-3.0-only
//! lume Phone Mirroring: an Android phone's screen in a window of its own
//! shape, used with this computer's pointer, touch and keyboard, like
//! macOS's iPhone Mirroring.
//!
//! - The picture is a subsurface under the interface, fed by the decoder
//!   itself ([`screen`], [`decoder`]): while the phone is used, the interface
//!   draws nothing.
//! - The phone's side (`lume-connect/mirror-server`) comes with this program
//!   and is started through Lume Connect or adb ([`phone`], [`link`]).
//! - There is no title bar. Two capsules come over the phone with the pointer,
//!   in a popup that exists only then. The border moves the window, its corner
//!   and Ctrl +, − and 0 size it, always in the phone's proportions, up to all
//!   the room of its screen ([`room`]). The picture has a pixel for each one
//!   here, and the size is there again the next time.
//! - Hidden (minimized, on another workspace), the phone stops sending and the
//!   decoder goes; still hidden half a minute later, so does the connection.
//! - With `--dark` the phone's own panel is dark while its screen shows here,
//!   unless who has it in hand, or a button of the capsules, lights it: then it
//!   stays so. This computer locked ([`desk`]) is as good as hidden then.
//!   Without it nothing here ever darkens a phone.
//!
//! A phone that is locked shows none of its screen: Android gives no picture of
//! where its PIN is typed. In the new look it is typed here, goes sealed to the
//! phone, once, and is kept nowhere. One that goes while it is locked, for it
//! sleeps, is looked for until it is back, and is not woken by that.
//!
//! `lume-mirror [device]` (a device of Lume Connect), or `--serial <serial>`
//! for one of adb. A second one for the same phone brings the first forward.

mod decoder;
mod desk;
mod input;
mod link;
mod nevoa;
mod once;
mod pad;
mod phone;
// The same file the Sidecar counts in: one allowance for both.
#[path = "../../../lume-connect/crates/lume-protocol/src/relay_use.rs"]
mod relay_use;
mod room;
mod screen;
mod seal;
mod session;
mod shown;
mod view;

use std::collections::HashSet;
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::sctk::reexports::csd_frame::WindowState;
use cosmic::cctk::sctk::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
use cosmic::iced::core::layout::Limits;
use cosmic::iced::event::{PlatformSpecific, wayland};
use cosmic::iced::futures::StreamExt;
use cosmic::iced::futures::channel::mpsc;
use cosmic::iced::platform_specific::runtime::wayland::CornerRadius;
use cosmic::iced::platform_specific::runtime::wayland::popup::{SctkPopupSettings, SctkPositioner};
use cosmic::iced::platform_specific::shell::commands::glass::{Glass, set_glass};
use cosmic::iced::platform_specific::shell::commands::motion::{self, Curve, Look, Motion};
use cosmic::iced::platform_specific::shell::commands::popup::{destroy_popup, get_popup};
use cosmic::iced::widget::stack;
use cosmic::iced::{self, Event as IcedEvent, Length, Rectangle, Size, Subscription, event, keyboard, mouse, window};
use cosmic::widget::{self, mouse_area};
use cosmic::{ApplicationExt, Element, executor};
use lume_ui::palette::Palette;
use lume_ui::sidebar;

use input::{Message as Told, Secret};
use link::{Codec, Panel, Quality, Refusal};
use phone::{Pick, There, Trouble, Wanted, Way};
use screen::Screen;
use session::{Ask, Session};
use view::{BAR_GAP, BAR_H, BAR_MIN_W, BORDER, Lock, Notice, Press, RADIUS, Tool, Unlock, Who, Why};

const APP_ID: &str = "org.lumeos.Mirror";
/// How long the phone may take to be unlocked, connected anew if it has to be.
const ANSWERS: Duration = Duration::from_secs(25);
/// Who was typing has stopped, after as long without a key.
const HUSH: Duration = Duration::from_secs(1);
/// The longest side of the phone's screen, at size 1.
const LONG: f32 = 780.0;
/// The sizes that Ctrl + and − go by. The last one is all the room there is.
const ZOOMS: [f32; 9] = [0.7, 0.85, 1.0, 1.15, 1.3, 1.5, 1.75, 2.0, 2.4];
/// A Galaxy S22 Ultra's, until the phone says its own.
const SHAPE: (u32, u32) = (1440, 3088);

/// How long one state takes to become the next, and the capsules to come.
const FADE: Duration = Duration::from_millis(180);
const BAR_FADE: Duration = Duration::from_millis(120);
/// How long the pointer may be on its way from the phone to the capsules.
const BAR_LINGERS: Duration = Duration::from_millis(350);
/// How long the window has a size before it is the one it stays with.
const SETTLES: Duration = Duration::from_millis(400);
/// How long the connection is kept for a window nobody sees.
const HIDDEN_FOR: Duration = Duration::from_secs(30);

fn main() -> iced::Result {
    let level = env_logger::Env::default().default_filter_or("warn,lume_mirror=info");
    env_logger::Builder::from_env(level).init();
    let options = match Options::read(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(e) => {
            eprintln!("lume-mirror: {e}\nusage: lume-mirror [device] [--serial SERIAL] [--codec h264|h265] [--fps N] [--mbps N]");
            std::process::exit(2);
        }
    };
    let Some(first) = once::first(&options.wanted) else { return Ok(()) };
    // As long as we are here, the next one finds us.
    let _first = first;
    if let Err(e) = gstreamer::init() {
        eprintln!("lume-mirror: no GStreamer: {e}");
        std::process::exit(1);
    }
    sidebar::init(APP_ID);
    let (shape, zoom) = first_size(&options.wanted);
    let size = window_size(shape, zoom);
    let settings = Settings::default()
        .size(size)
        .size_limits(Limits::NONE.min_width(size.width).max_width(size.width).min_height(size.height).max_height(size.height))
        // Its corner sizes it, by itself.
        .resizable(Some(0.0))
        .client_decorations(true)
        .transparent(true);
    cosmic::app::run::<App>(lume_ui::settings(settings), options)
}

#[derive(Debug, Clone, PartialEq)]
struct Options {
    wanted: Wanted,
    codec: Option<Codec>,
    fps: u32,
    mbps: u32,
    /// The phone's own panel may be darkened, and is to begin with.
    dark: bool,
}

impl Options {
    fn read(args: impl Iterator<Item = String>) -> Result<Options, String> {
        let mut options = Options { wanted: Wanted::Any, codec: None, fps: 60, mbps: 14, dark: false };
        let mut args = args;
        while let Some(arg) = args.next() {
            let mut value = |least: u32, most: u32| {
                let value = args.next().and_then(|v| v.parse().ok());
                value.filter(|v| (least..=most).contains(v)).ok_or(format!("{arg}: {least} to {most}"))
            };
            match arg.as_str() {
                "--dark" => options.dark = true,
                "--fps" => options.fps = value(10, 240)?,
                "--mbps" => options.mbps = value(1, 80)?,
                "--serial" => options.wanted = Wanted::Serial(args.next().ok_or("--serial: which?")?),
                "--codec" => {
                    options.codec = Some(match args.next().as_deref() {
                        Some("h264") => Codec::H264,
                        Some("h265") => Codec::H265,
                        _ => return Err("--codec: h264 or h265".into()),
                    });
                }
                _ if arg.starts_with('-') => return Err(format!("{arg}?")),
                _ if options.wanted == Wanted::Any => options.wanted = Wanted::Device(arg),
                _ => return Err("one phone at a time".into()),
            }
        }
        Ok(options)
    }
}

/// The window for a phone's screen of this shape.
fn window_size((w, h): (u32, u32), zoom: f32) -> Size {
    let (w, h) = (w as f32, h as f32);
    let scale = LONG * zoom / w.max(h);
    Size::new((w * scale).round() + 2.0 * BORDER, (h * scale).round() + 2.0 * BORDER)
}

/// How large it is made by its corner at `x`, `y`, and `most` at most.
fn zoom_to((w, h): (u32, u32), x: f32, y: f32, most: f32) -> f32 {
    let one = window_size((w, h), 1.0);
    (x / one.width).max(y / one.height).max(ZOOMS[0]).min(most)
}

/// The size after `zoom`, up or down: `most` is the last one.
fn zoom_step(zoom: f32, by: i32, most: f32) -> f32 {
    match by {
        0 => 1.0f32.min(most),
        1.. => ZOOMS.into_iter().find(|z| *z > zoom + 0.01).unwrap_or(most).min(most),
        _ => ZOOMS.into_iter().rev().find(|z| *z < zoom - 0.01).unwrap_or(ZOOMS[0]).min(most),
    }
}

/// The largest size at which all of the window is in `room`.
fn zoom_in((w, h): (u32, u32), room: Size) -> f32 {
    let (w, h) = (w as f32, h as f32);
    let one = LONG / w.max(h);
    // Rounded up it would be a pixel too large.
    let fits = |room: f32, side: f32| (room - 2.0 * BORDER - 0.5) / (side * one);
    fits(room.width, w).min(fits(room.height, h)).max(0.2)
}

/// Whether nobody sees the difference: the phone's encoder takes multiples of
/// 8, which is a pixel more or less of the window.
fn is_same_shape(a: (u32, u32), b: (u32, u32)) -> bool {
    let (a, b) = ((a.0 as f32 / a.1 as f32), (b.0 as f32 / b.1 as f32));
    (a / b - 1.0).abs() < 0.005
}

/// The shape and size the window had the last time, for the same phone.
fn first_size(wanted: &Wanted) -> ((u32, u32), f32) {
    // No larger than any screen: where there is less room than it asks for, it is made to fit.
    phone::last_size(wanted).map_or((SHAPE, 1.0), |(shape, zoom)| (shape, zoom.clamp(ZOOMS[0], 4.0)))
}

/// The size it has to have where there is less room than for `zoom`: `given`
/// is what the compositor made of that, which has the phone's shape no more.
fn zoom_that_fits(shape: (u32, u32), zoom: f32, given: Size) -> Option<f32> {
    let (asked, one) = (window_size(shape, zoom), window_size(shape, 1.0));
    let is_less = given.width < asked.width - 1.0 || given.height < asked.height - 1.0;
    is_less.then(|| (given.width / one.width).min(given.height / one.height).max(0.2) - 0.001)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Notice(Notice),
    Live,
}

#[derive(Debug, Clone)]
enum Message {
    Look(Box<Palette>),
    /// The window is there: only now can something be asked of it.
    Mapped(window::Id),
    Opened(Option<Screen>),
    Sized(window::Id, Size),
    /// Where the window is, if the compositor says.
    Room(Option<room::Room>),
    /// Of the session with this number.
    Session(u64, session::Event),
    Press(Press),
    /// What unlocks the phone, as far as it was typed.
    Typed(Secret),
    /// The phone had its time to answer, unless it was asked again since.
    NoAnswer(u64),
    /// The connection went while the phone was locked: to be looked for again.
    LookAgain(u64),
    Pad(pad::Done),
    Tool(Tool),
    Key(keyboard::Event),
    Drag,
    /// It is on a screen of another scale.
    Rescaled,
    /// The pointer came into a window of ours, or left it.
    Pointer(window::Id, bool),
    /// The capsules' time is over, unless the pointer came back since.
    Leave(u64),
    Focus(window::Id, bool),
    Hidden(window::Id, bool),
    /// This computer is locked, or no longer.
    Locked(bool),
    /// Whether the window is as large as asked, by now.
    Fit(u64),
    /// It has been hidden for long, unless it was seen since.
    StillHidden(u64),
    Closed(window::Id),
    Frame,
}

struct App {
    core: Core,
    look: Palette,
    options: Options,
    name: String,
    screen: Option<Screen>,
    session: Option<Session>,
    /// Which one: what an older one still says is not listened to.
    number: u64,
    phase: Phase,
    /// The app on the phone is not to be seen here: a notice is where its
    /// screen would be, for as long as the phone says so.
    is_guarded: bool,
    /// What it was before, and since when it is not.
    before: Option<(Phase, Instant)>,
    connecting_since: Instant,
    shape: (u32, u32),
    zoom: f32,
    /// The size the person gave it: it is that again where there is room for it.
    wish: f32,
    /// The size the window was given, and how often it, or what is asked for, changed.
    given: Size,
    sizes: u64,
    room: Option<room::Room>,
    /// The first connection waits for `room`, to ask for as fine a picture as it takes.
    opening: bool,
    /// The longest side of the picture the phone was asked for.
    fine: u32,
    /// The window has a size that nobody has looked at yet (`settled`).
    settles: bool,
    /// The size it was made where there was not the room for more of `wish`: it has it once it is moved.
    cramped: Option<f32>,
    focused: bool,
    /// The window cannot be seen: the compositor says so, or the lock is over it.
    suspended: bool,
    locked: bool,
    hidden: bool,
    hides: u64,
    /// It was live when the connection was let go: it is to be again.
    resume: bool,
    bar: Option<window::Id>,
    bar_pointers: HashSet<window::Id>,
    bar_leaves: u64,
    lights: lume_ui::lights::State,
    over: Option<u8>,
    keys_down: HashSet<i32>,
    /// The phone's own panel is to be off, as long as this window lives.
    dark: bool,
    /// Those there are to choose from.
    others: Vec<There>,
    /// The phone was picked before.
    is_kept: bool,
    typed: Secret,
    unlock: Unlock,
    /// What the phone had in front when it did not take it.
    front: String,
    /// How often it was tried.
    unlocks: u64,
    /// Whose lock it is: what was typed is for no other phone.
    phone: Option<Way>,
    /// Somebody was typing when the phone was unlocked by hand: when the last
    /// key was, for what is left of it is not for the phone.
    hushed: Option<Instant>,
    /// To be sent once the phone says that it is locked, for the connection is a new one.
    pending: Option<Secret>,
    /// The phone of this connection said that it is locked.
    is_heard: bool,
    /// How often the phone was looked for since it went while it was locked.
    looks: u32,
}

impl App {
    fn connect(&mut self) -> Task<Message> {
        self.connect_to(Pick::Usual)
    }

    /// Looks for a phone that went while it was locked: it stays as dark as it
    /// is, and here nothing is said of it.
    fn look_again(&mut self) -> Task<Message> {
        self.begin(Pick::Usual, false, true)
    }

    /// Sends what was typed, once. It is kept nowhere.
    fn unlock(&mut self) -> Task<Message> {
        let lock = Lock { typed: &self.typed.0, unlock: self.unlock, front: "" };
        if self.phase != Phase::Notice(Notice::Locked) || !lock.can_unlock() {
            return Task::none();
        }
        let secret = std::mem::take(&mut self.typed);
        self.unlock = Unlock::Tries;
        self.unlocks += 1;
        let gives_up = later(ANSWERS, Message::NoAnswer(self.unlocks));
        if let Some(session) = self.session.as_ref().filter(|_| self.is_heard) {
            session.tell(Told::Unlock(secret));
            return gives_up;
        }
        self.pending = Some(secret);
        let looks = if self.session.is_none() && self.screen.is_some() { self.look_again() } else { Task::none() };
        Task::batch([looks, gives_up])
    }

    /// What waited for the phone to say that it is locked: it is sent once.
    fn owed(&mut self) -> Option<Told> {
        self.pending.take().map(Told::Unlock)
    }

    /// The phone was not unlocked from here: it may be tried again.
    fn still_locked(&mut self, why: Unlock) -> Task<Message> {
        self.pending = None;
        self.unlock = why;
        widget::text_input::focus(nevoa::SECRET.clone())
    }

    fn forget(&mut self) {
        (self.typed, self.pending, self.unlock) = (Secret::default(), None, Unlock::Asks);
    }

    /// Nothing is kept unless the person picked it.
    fn pick(&mut self, number: usize) -> Task<Message> {
        let Some(id) = self.others.get(number).map(|other| other.id.clone()) else { return Task::none() };
        phone::keep(&self.options.wanted, &id);
        self.connect_to(Pick::This(id))
    }

    fn connect_to(&mut self, how: Pick) -> Task<Message> {
        self.open(how, false)
    }

    /// `again`: by itself, for the window is seen once more.
    fn open(&mut self, how: Pick, again: bool) -> Task<Message> {
        self.looks = 0;
        let begins = self.begin(how, true, again);
        if self.session.is_none() {
            return begins;
        }
        self.connecting_since = Instant::now();
        Task::batch([self.go(Phase::Notice(Notice::Connecting)), begins])
    }

    fn begin(&mut self, how: Pick, wakes: bool, again: bool) -> Task<Message> {
        self.is_heard = false;
        let Some(screen) = self.screen.clone() else {
            return self.go(Phase::Notice(Notice::Off(Why::Failed)));
        };
        self.number += 1;
        let number = self.number;
        self.is_guarded = false;
        self.fine = self.fineness();
        let quality = Quality {
            codec: self.options.codec.unwrap_or_else(decoder::preferred),
            size: self.fine,
            fps: self.options.fps,
            mbps: self.options.mbps,
        };
        let (say, hear) = mpsc::unbounded();
        let session = Session::start(Ask { wanted: self.options.wanted.clone(), how, quality, wakes, again }, screen, say);
        // The first thing it hears: it does so once its picture is here.
        if self.dark {
            session.tell(Told::Panel(false));
        }
        // Nor darkened behind the lock of this computer.
        if self.hidden {
            session.show(false);
        }
        self.session = Some(session);
        Task::stream(hear.map(move |e| cosmic::Action::App(Message::Session(number, e))))
    }

    fn disconnect(&mut self, why: Why) -> Task<Message> {
        self.is_kept = phone::kept(&self.options.wanted).is_some();
        self.leave(Notice::Off(why))
    }

    fn leave(&mut self, notice: Notice) -> Task<Message> {
        self.let_go();
        self.number += 1;
        self.session = None;
        self.resume = false;
        self.go(Phase::Notice(notice))
    }

    fn go(&mut self, phase: Phase) -> Task<Message> {
        if self.phase == phase {
            return Task::none();
        }
        self.before = Some((self.phase, Instant::now()));
        if self.phase == Phase::Live {
            self.let_go();
        }
        self.hushed = (phase == Phase::Live && !self.typed.0.is_empty()).then(Instant::now);
        self.forget();
        self.phase = phase;
        Task::none()
    }

    /// What is still down here comes up on the phone: we may not hear when it does.
    fn let_go(&mut self) {
        for code in std::mem::take(&mut self.keys_down) {
            self.tell(Told::Key { down: false, code, meta: 0 });
        }
        self.tell(Told::Touch { what: input::Touch::Cancel, id: 0, at: iced::Point::ORIGIN });
    }

    /// How far the present state has come, and the last one gone.
    fn fade(&self) -> f32 {
        self.before.map_or(1.0, |(_, since)| (since.elapsed().as_secs_f32() / FADE.as_secs_f32()).min(1.0))
    }

    /// Glass while there is some to see: the compositor blurs behind the
    /// window only then, and in the new look never, for its notices are on a
    /// page. With the frame that is drawn now.
    fn declare_glass(&self) {
        let Some(id) = self.core.main_window_id() else { return };
        let notice = self.phase != Phase::Live || self.before.is_some();
        let clear = !nevoa::on() && notice && sidebar::alpha(self.focused) < 1.0;
        // Past any size it gets: it ends where the window does.
        let all = Rectangle { x: 0.0, y: 0.0, width: 32767.0, height: 32767.0 };
        // Declared with none too: a window without any is taken for opaque, and
        // the phone's screen is under it.
        set_glass(id, Some(Glass { blur: clear.then_some(all).into_iter().collect(), opaque: Vec::new() }));
    }

    fn tell(&self, told: Told) {
        if let Some(session) = self.session.as_ref().filter(|_| self.phase == Phase::Live) {
            session.tell(told);
        }
    }

    fn resize(&mut self, shape: (u32, u32), zoom: f32) -> Task<Message> {
        let (was, size) = (window_size(self.shape, self.zoom), window_size(shape, zoom));
        (self.shape, self.zoom) = (shape, zoom);
        if was == size {
            return Task::none();
        }
        let Some(id) = self.core.main_window_id() else { return Task::none() };
        self.sizes += 1;
        // One of a single size floats and is not sized by anybody else. The
        // picture follows once it has it (`Message::Sized`).
        Task::batch([
            window::set_min_size(id, None),
            window::set_max_size(id, None),
            window::resize(id, size),
            window::set_min_size(id, Some(size)),
            window::set_max_size(id, Some(size)),
            self.close_bar(),
        ])
    }

    /// The phone's screen fills the window up to its border.
    fn fill(&self, window: Size) {
        if let Some(screen) = &self.screen {
            screen.resize((window.width - 2.0 * BORDER) as i32, (window.height - 2.0 * BORDER) as i32);
        }
    }

    fn step_zoom(&mut self, by: i32) -> Task<Message> {
        let zoom = zoom_step(self.zoom, by, self.most_where_it_is());
        self.wished(zoom)
    }

    /// A size the person asks for.
    fn wished(&mut self, zoom: f32) -> Task<Message> {
        // To ask for more where there is no more is no wish for less.
        if (zoom - self.zoom).abs() > 0.001 {
            self.wish = zoom;
            self.cramped = None;
        }
        self.resize(self.shape, zoom)
    }

    /// The largest it may be where it is, for it grows to the right and down: no
    /// further than the screen goes. One that is larger already may stay so.
    fn most_where_it_is(&self) -> f32 {
        let most = self.room.map_or(ZOOMS[ZOOMS.len() - 1], |room| zoom_in(self.shape, room.where_it_is()));
        most.max(self.zoom)
    }

    /// The size it has on this screen: the person's, or as much of it as there is room for.
    fn fitting(&mut self) -> f32 {
        let was = self.zoom;
        let zoom = self.as_wished(self.shape);
        // One that is not all on the screen, and could be, was left so.
        if was <= self.most() { zoom.max(was) } else { zoom }
    }

    /// The person's size in `shape`, or as much of it as goes to the right and down from where it is.
    fn as_wished(&mut self, shape: (u32, u32)) -> f32 {
        let Some(room) = self.room else { return self.wish };
        let all = self.wish.min(zoom_in(shape, room.size));
        let zoom = all.min(zoom_in(shape, room.where_it_is()));
        self.cramped = (zoom < all - 0.001).then_some(zoom);
        zoom
    }

    /// Moved to where there is more room for one that had too little. It takes it
    /// once: where the compositor gives it less it does so again.
    fn roomier(&mut self) -> Option<f32> {
        let was = self.cramped?;
        let zoom = self.as_wished(self.shape);
        if zoom > was + 0.001 {
            return Some(zoom.max(self.zoom));
        }
        self.cramped = Some(was);
        None
    }

    /// The largest it may be on this screen, wherever it is on it.
    fn most(&self) -> f32 {
        self.room.map_or(ZOOMS[ZOOMS.len() - 1], |room| zoom_in(self.shape, room.size))
    }

    /// The longest side of a picture with a pixel for each one here.
    fn fineness(&self) -> u32 {
        let scale = self.room.map_or(1.0, |room| room.scale);
        // Never coarser than it was at any size before, nor than a phone has.
        ((LONG * self.zoom * scale).ceil() as u32).next_multiple_of(8).clamp(1600, 4096)
    }

    /// Once the window stays as it is: asks for a finer picture, or one that is
    /// less work, and has the size for the next time.
    fn settled(&mut self) {
        let fine = self.fineness();
        if fine != self.fine && self.phase == Phase::Live {
            self.fine = fine;
            self.tell(Told::Fine(fine));
        }
        if self.phase == Phase::Live {
            let (w, h) = self.shape;
            phone::note_size(&self.options.wanted, (w.min(h), w.max(h)), self.wish);
        }
    }

    fn open_bar(&mut self) -> Task<Message> {
        let Some(parent) = self.core.main_window_id().filter(|_| self.bar.is_none()) else { return Task::none() };
        let id = window::Id::unique();
        self.bar = Some(id);
        self.lights = lume_ui::lights::State { active: true, hovered: false };
        self.over = None;
        let size = window_size(self.shape, self.zoom);
        let width = size.width.max(BAR_MIN_W);
        // The new look's surface has the capsules' shadow on it too.
        let (all, over, zone) = if nevoa::on() {
            let (all, zone) = nevoa::bar_surface(width);
            (all, BAR_GAP - nevoa::room().bottom, Some(vec![zone]))
        } else {
            (Size::new(width, BAR_H), BAR_GAP, None)
        };
        let settings = SctkPopupSettings {
            parent,
            id,
            positioner: SctkPositioner {
                size: Some((all.width as u32, all.height as u32)),
                size_limits: Limits::NONE
                    .min_width(all.width)
                    .max_width(all.width)
                    .min_height(all.height)
                    .max_height(all.height),
                anchor_rect: Rectangle { x: 0, y: 0, width: size.width as i32, height: size.height as i32 },
                anchor: Anchor::Top,
                gravity: Gravity::Top,
                offset: (0, -over as i32),
                // Slides, and never flips: at the top of the screen it is over
                // the phone's own.
                constraint_adjustment: 3,
                reactive: true,
            },
            parent_size: None,
            grab: false,
            close_with_children: false,
            input_zone: zone,
        };
        let mut tasks = vec![get_popup(settings)];
        if motion::is_supported() {
            let come = Motion::to(Look::new().opacity(1.0)).from(Look::new().opacity(0.0));
            tasks.push(motion::surface_motion(id, come.over(BAR_FADE, Curve::OutQuad).with_frame()).discard());
        }
        Task::batch(tasks)
    }

    fn close_bar(&mut self) -> Task<Message> {
        let Some(id) = self.bar.take() else { return Task::none() };
        self.bar_pointers.remove(&id);
        if !motion::is_supported() {
            return destroy_popup(id);
        }
        let go = Motion::to(Look::new().opacity(0.0)).over(BAR_FADE, Curve::OutQuad);
        motion::surface_motion(id, go).discard().chain(destroy_popup(id))
    }

    fn pointer(&mut self, id: window::Id, here: bool) -> Task<Message> {
        self.bar_leaves += 1;
        if here {
            self.bar_pointers.insert(id);
            return self.open_bar();
        }
        self.bar_pointers.remove(&id);
        let leaves = self.bar_leaves;
        later(BAR_LINGERS, Message::Leave(leaves))
    }

    fn hide(&mut self) -> Task<Message> {
        let hidden = self.suspended || self.locked;
        if self.hidden == hidden {
            return Task::none();
        }
        log::info!("{}", if hidden { "hidden" } else { "seen again" });
        if hidden {
            self.let_go();
            self.forget();
        }
        self.hidden = hidden;
        self.hides += 1;
        if let Some(session) = &self.session {
            session.show(!hidden);
        }
        if hidden {
            let hides = self.hides;
            return Task::batch([self.close_bar(), later(HIDDEN_FOR, Message::StillHidden(hides))]);
        }
        if std::mem::take(&mut self.resume) { self.open(Pick::Usual, true) } else { Task::none() }
    }

    fn session(&mut self, event: session::Event) -> Task<Message> {
        match event {
            // One that is only found may not let us in, again and again.
            session::Event::Connected(phone) => {
                if let Some(session) = &mut self.session {
                    session.connected(&phone);
                }
                Task::none()
            }
            session::Event::Found(phone) => {
                // The same one by another way is not known to be the same.
                if self.phone.as_ref() != Some(&phone.way) {
                    self.forget();
                }
                (self.phone, self.name) = (Some(phone.way), phone.name);
                self.retitle()
            }
            session::Event::Locked(true) => {
                (self.is_heard, self.looks) = (true, 0);
                if let (Some(told), Some(session)) = (self.owed(), &self.session) {
                    session.tell(told);
                }
                self.go(Phase::Notice(Notice::Locked))
            }
            session::Event::StillLocked(Refusal::Wrong) => self.still_locked(Unlock::Wrong),
            session::Event::StillLocked(Refusal::NotAsked(front)) => {
                log::warn!("not typed: the phone's lock is not in front");
                self.front = front;
                self.still_locked(Unlock::NotAsked)
            }
            // Its picture comes next.
            session::Event::Locked(false) => Task::none(),
            session::Event::Size(w, h) if is_same_shape(self.shape, (w, h)) => Task::none(),
            session::Event::Size(w, h) => {
                // On its side it may have less room.
                let zoom = self.as_wished((w, h));
                self.resize((w, h), zoom)
            }
            session::Event::Showing => {
                let sizes = self.sizes;
                let phase = if self.is_guarded { Phase::Notice(Notice::Guarded) } else { Phase::Live };
                Task::batch([self.go(phase), later(SETTLES, Message::Fit(sizes))])
            }
            session::Event::Guarded(is) => {
                self.is_guarded = is;
                // Locked, or with no picture yet, it is for when there is one.
                match self.phase {
                    Phase::Live if is => self.go(Phase::Notice(Notice::Guarded)),
                    Phase::Notice(Notice::Guarded) if !is => self.go(Phase::Live),
                    _ => Task::none(),
                }
            }
            session::Event::Panel(panel) => {
                log::info!("the phone's panel: {panel:?}");
                if panel == Panel::Kept {
                    self.dark = false;
                }
                Task::none()
            }
            session::Event::Ended(trouble) => {
                if let Trouble::Failed(why) = &trouble {
                    log::warn!("{why}");
                }
                // The connection does not outlive a long sleep: once seen, it
                // is there again.
                let is_locked = self.phase == Phase::Notice(Notice::Locked);
                let is_shown = matches!(self.phase, Phase::Live | Phase::Notice(Notice::Guarded));
                if self.hidden && (is_shown || is_locked) && trouble != Trouble::TurnedOff {
                    self.session = None;
                    self.number += 1;
                    self.resume = true;
                    return Task::none();
                }
                // Locked it sleeps, and its network with it: it comes back by itself.
                if is_locked && matches!(trouble, Trouble::Away | Trouble::Shizuku | Trouble::Failed(_)) {
                    self.session = None;
                    self.number += 1;
                    self.is_heard = false;
                    let next = later(look_after(self.looks), Message::LookAgain(self.number));
                    self.looks += 1;
                    let told = if self.unlock == Unlock::Tries { self.still_locked(Unlock::Away) } else { Task::none() };
                    return Task::batch([next, told]);
                }
                if trouble == Trouble::Spent {
                    // By itself: where it was turned off on the phone meanwhile, it stays so.
                    return if is_locked { self.look_again() } else { self.open(Pick::Usual, true) };
                }
                self.disconnect(match trouble {
                    Trouble::Choose(others) => {
                        self.others = others;
                        self.name = phone::expected_name(&self.options.wanted);
                        return self.leave(Notice::Choose);
                    }
                    Trouble::Away | Trouble::Spent => Why::Away,
                    Trouble::Shizuku => Why::Shizuku,
                    Trouble::NoKey => Why::NoKey,
                    Trouble::Unproven => Why::Unproven,
                    Trouble::Stopped => Why::Stopped,
                    Trouble::TurnedOff => Why::TurnedOff,
                    Trouble::Failed(_) => Why::Failed,
                })
            }
        }
    }

    fn is_hushed(&self) -> bool {
        self.hushed.is_some_and(|last| last.elapsed() < HUSH)
    }

    fn retitle(&mut self) -> Task<Message> {
        once::note(&self.options.wanted, &self.name);
        match self.core.main_window_id() {
            Some(id) => self.set_window_title(self.name.clone(), id),
            None => Task::none(),
        }
    }

    fn key(&mut self, event: keyboard::Event) -> Task<Message> {
        if let keyboard::Event::KeyPressed { key, modifiers, .. } = &event
            && modifiers.control()
            && let keyboard::Key::Character(c) = key.as_ref()
        {
            match c {
                "+" | "=" => return self.step_zoom(1),
                "-" => return self.step_zoom(-1),
                "0" => return self.step_zoom(0),
                _ => {}
            }
        }
        if self.phase == Phase::Live && self.is_hushed() && matches!(event, keyboard::Event::KeyPressed { .. }) {
            self.hushed = Some(Instant::now());
            return Task::none();
        }
        match input::key(&event) {
            Some(_) if self.phase != Phase::Live => {}
            Some(Told::Key { down: true, code, meta }) => {
                self.keys_down.insert(code);
                self.tell(Told::Key { down: true, code, meta });
            }
            // One that was typed as text never went down there.
            Some(Told::Key { down: false, code, .. }) if !self.keys_down.remove(&code) => {}
            Some(told) => self.tell(told),
            None => {}
        }
        Task::none()
    }

    fn tool(&mut self, tool: Tool) -> Task<Message> {
        let key = match tool {
            Tool::Close => return self.close(),
            Tool::Minimize => {
                return self.core.main_window_id().map_or(Task::none(), |id| window::minimize(id, true));
            }
            Tool::Grab => return self.drag(),
            Tool::Lights(over) => {
                self.lights.hovered = over;
                return Task::none();
            }
            Tool::Over(key) => {
                self.over = key;
                return Task::none();
            }
            Tool::Rotate => {
                self.tell(Told::Rotate);
                return Task::none();
            }
            // There is no button for it.
            Tool::Panel if !self.options.dark => return Task::none(),
            Tool::Panel => {
                self.dark = !self.dark;
                self.tell(Told::Panel(!self.dark));
                return Task::none();
            }
            Tool::Back => input::BACK,
            Tool::Home => input::HOME,
            Tool::Recents => input::RECENTS,
        };
        input::press(key).into_iter().for_each(|told| self.tell(told));
        Task::none()
    }

    fn close(&mut self) -> Task<Message> {
        self.let_go();
        // The window's connection goes with it, whoever draws there still.
        if let Some(screen) = self.screen.take() {
            screen.close();
        }
        if let Some(session) = self.session.take() {
            session.end();
        }
        self.number += 1;
        iced::exit()
    }
}

/// Asks the compositor where the window is.
fn find_room() -> Task<Message> {
    Task::future(async { cosmic::Action::App(Message::Room(room::here().await)) })
}

/// How long to wait before a locked phone that went is looked for the next time.
fn look_after(looks: u32) -> Duration {
    // Soon while somebody may be about to unlock it, and for minutes; then seldom.
    Duration::from_secs(match looks {
        0..=2 => 3 << looks,
        3..=20 => 12,
        21 => 24,
        22 => 48,
        _ => 60,
    })
}

fn later(time: Duration, message: Message) -> Task<Message> {
    Task::future(async move {
        tokio::time::sleep(time).await;
        cosmic::Action::App(message)
    })
}

impl cosmic::Application for App {
    type Executor = executor::Default;
    type Flags = Options;
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, options: Options) -> (Self, Task<Message>) {
        core.window.content_container = false;
        core.window.show_headerbar = false;
        core.window.sharp_corners = false;
        let r = RADIUS as u32;
        core.window.corner_radius = Some(CornerRadius { top_left: r, top_right: r, bottom_left: r, bottom_right: r });
        // The glass is ours (`declare_glass`).
        core.set_auto_blur(Default::default());
        let name = phone::expected_name(&options.wanted);
        let (shape, zoom) = first_size(&options.wanted);
        let mut app = App {
            core,
            look: lume_ui::theme::current(),
            name,
            screen: None,
            session: None,
            number: 0,
            others: Vec::new(),
            is_kept: false,
            phase: Phase::Notice(Notice::Connecting),
            is_guarded: false,
            before: None,
            connecting_since: Instant::now(),
            shape,
            zoom,
            wish: zoom,
            given: window_size(shape, zoom),
            sizes: 0,
            room: None,
            opening: false,
            fine: 1600,
            settles: false,
            cramped: None,
            dark: options.dark,
            options,
            focused: true,
            suspended: false,
            locked: false,
            hidden: false,
            hides: 0,
            resume: false,
            bar: None,
            bar_pointers: HashSet::new(),
            bar_leaves: 0,
            lights: lume_ui::lights::State::default(),
            over: None,
            keys_down: HashSet::new(),
            typed: Secret::default(),
            unlock: Unlock::Asks,
            front: String::new(),
            unlocks: 0,
            phone: None,
            hushed: None,
            pending: None,
            is_heard: false,
            looks: 0,
        };
        let title = app.retitle();
        (app, title)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Look(look) => {
                self.look = *look;
                sidebar::reload();
            }
            Message::Mapped(id) => {
                if self.core.main_window_id() == Some(id) && self.screen.is_none() {
                    let screen = window::run(id, under).map(|screen| cosmic::Action::App(Message::Opened(screen)));
                    return screen;
                }
            }
            Message::Opened(screen) => {
                self.screen = screen;
                self.fill(window_size(self.shape, self.zoom));
                self.opening = true;
                return find_room();
            }
            Message::Room(room) => {
                let place = |room: Option<room::Room>| room.map(|room| (room.size, room.scale));
                let is_other = room.is_some() && place(room) != place(self.room);
                self.room = room.or(self.room);
                let opens = std::mem::take(&mut self.opening).then(|| self.connect());
                // Only for another screen: where the compositor gave it less, it does so again.
                let zoom = if is_other {
                    self.fitting()
                } else {
                    self.roomier().unwrap_or_else(|| self.zoom.min(self.most()))
                };
                let fits = ((self.zoom - zoom).abs() > 0.001).then(|| self.resize(self.shape, zoom));
                self.settles |= is_other;
                if fits.is_none() && std::mem::take(&mut self.settles) {
                    self.settled();
                }
                return Task::batch(opens.into_iter().chain(fits));
            }
            Message::Sized(id, size) => {
                if self.core.main_window_id() == Some(id) {
                    self.fill(size);
                    // Looked at once it stays so: larger ones may be on their way.
                    self.given = size;
                    self.sizes += 1;
                    return later(SETTLES, Message::Fit(self.sizes));
                }
            }
            Message::Fit(sizes) if sizes == self.sizes => {
                if let Some(zoom) = zoom_that_fits(self.shape, self.zoom, self.given) {
                    return self.resize(self.shape, zoom);
                }
                // The capsules went with the size before (`resize`), and a
                // pointer that is still on the window does not enter it again.
                let is_on = self.core.main_window_id().is_some_and(|id| self.bar_pointers.contains(&id));
                let bar = if is_on && !self.hidden { self.open_bar() } else { Task::none() };
                self.settles = true;
                return Task::batch([bar, find_room()]);
            }
            Message::Fit(_) => {}
            Message::Session(number, event) if number == self.number => return self.session(event),
            Message::Session(..) => {}
            Message::Press(Press::Connect) => return self.connect(),
            Message::Press(Press::Disconnect) => return self.disconnect(Why::Stopped),
            Message::Press(Press::Settings) => open_settings(),
            Message::Press(Press::Other) => return self.connect_to(Pick::Ask),
            Message::Press(Press::Pick(number)) => return self.pick(number),
            Message::Press(Press::Unlock) => return self.unlock(),
            // Of all that is pressed here, the one thing that gets to the phone.
            Message::Press(Press::Home) => {
                if let Some(session) = self.session.as_ref().filter(|_| self.phase == Phase::Notice(Notice::Guarded)) {
                    input::press(input::HOME).into_iter().for_each(|told| session.tell(told));
                }
            }
            // What was wrong is another one from here on.
            Message::Typed(secret) if self.unlock != Unlock::Tries => (self.typed, self.unlock) = (secret, Unlock::Asks),
            Message::Typed(_) => {}
            Message::NoAnswer(unlocks) => {
                if unlocks == self.unlocks && self.unlock == Unlock::Tries {
                    let told = self.still_locked(Unlock::Away);
                    if self.session.take().is_none() {
                        return told;
                    }
                    // Its connection is one in name only.
                    self.number += 1;
                    self.is_heard = false;
                    return Task::batch([told, later(look_after(0), Message::LookAgain(self.number))]);
                }
            }
            Message::LookAgain(number) => {
                if number == self.number && self.session.is_none() && self.phase == Phase::Notice(Notice::Locked) {
                    if self.hidden {
                        self.resume = true;
                    } else {
                        return self.look_again();
                    }
                }
            }
            Message::Pad(pad::Done::Told(told)) => {
                if matches!(told, Told::Touch { what: input::Touch::Down, .. }) {
                    self.hushed = None;
                }
                self.tell(told);
            }
            Message::Pad(pad::Done::Drag) | Message::Drag => return self.drag(),
            Message::Pad(pad::Done::Size(at)) => {
                let zoom = zoom_to(self.shape, at.x, at.y, self.most_where_it_is());
                return self.wished(zoom);
            }
            Message::Tool(tool) => return self.tool(tool),
            Message::Key(event) => return self.key(event),
            Message::Rescaled => return find_room(),
            Message::Pointer(id, here) => {
                // It may have been taken to another screen since.
                let room = if here && self.core.main_window_id() == Some(id) { find_room() } else { Task::none() };
                return Task::batch([self.pointer(id, here), room]);
            }
            Message::Leave(leaves) => {
                if leaves == self.bar_leaves && self.bar_pointers.is_empty() {
                    return self.close_bar();
                }
            }
            // The capsules' are nobody's.
            Message::Focus(id, _) | Message::Hidden(id, _) if self.core.main_window_id() != Some(id) => {}
            Message::Focus(_, focused) => {
                self.focused = focused;
                if !focused {
                    self.let_go();
                }
            }
            Message::Hidden(_, suspended) => {
                self.suspended = suspended;
                return self.hide();
            }
            Message::Locked(locked) => {
                self.locked = locked;
                return self.hide();
            }
            Message::StillHidden(hides) => {
                if hides == self.hides && self.session.is_some() {
                    log::info!("hidden for long: the connection goes");
                    self.session = None;
                    self.number += 1;
                    self.resume = true;
                    if let Some(screen) = &self.screen {
                        screen.hide();
                    }
                }
            }
            Message::Closed(id) => {
                if self.core.main_window_id() == Some(id) {
                    return self.close();
                }
                if self.bar == Some(id) {
                    self.bar = None;
                    self.bar_pointers.remove(&id);
                }
            }
            Message::Frame => {
                if self.before.is_some_and(|(_, since)| since.elapsed() >= FADE) {
                    self.before = None;
                    // Not before: the notice was under the other one.
                    if self.phase == Phase::Notice(Notice::Locked) && nevoa::on() {
                        return widget::text_input::focus(nevoa::SECRET.clone());
                    }
                    // Gone under the notice: not to be seen when it goes. Under this
                    // one more pictures come, and the last one is as the phone is.
                    if !matches!(self.phase, Phase::Live | Phase::Notice(Notice::Guarded))
                        && let Some(screen) = &self.screen
                    {
                        screen.hide();
                    }
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let fade = self.fade();
        self.declare_glass();
        let time = self.connecting_since.elapsed();
        let mut layers: Vec<Element<'_, Message>> = Vec::with_capacity(6);
        let lock = Lock { typed: &self.typed.0, unlock: self.unlock, front: &self.front };
        let typed = |text| Message::Typed(Secret(text));
        let mut show = |phase: Phase, alpha: f32| match phase {
            Phase::Notice(notice) => {
                let who = Who { name: &self.name, is_kept: self.is_kept, others: &self.others, lock };
                layers.push(view::notice(notice, who, &self.look, alpha, time, Message::Press, typed));
            }
            Phase::Live => {}
        };
        let was = self.before.map(|(phase, _)| phase);
        if let Some(was) = was {
            show(was, 1.0 - fade);
        }
        show(self.phase, fade);
        // The glass goes only for the phone's screen, and comes back for the rest.
        let plate = match (was, self.phase) {
            (Some(Phase::Live), _) => fade,
            (Some(_), Phase::Live) => 1.0 - fade,
            (None, Phase::Live) => 0.0,
            _ => 1.0,
        };
        if plate > 0.0 {
            layers.insert(0, view::plate(&self.look, self.focused, plate));
        }
        if plate < 1.0 {
            layers.insert(0, view::border());
        }
        let all: Element<'_, Message> = stack(layers).width(Length::Fill).height(Length::Fill).into();
        if self.phase == Phase::Live {
            return stack![all, Element::from(pad::pad(BORDER, Message::Pad))].into();
        }
        mouse_area(all).on_press(Message::Drag).into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if self.bar.is_some_and(|bar| bar != id) {
            return widget::Space::new().into();
        }
        let dark = self.options.dark.then_some(self.dark);
        view::bar(&self.look, self.lights, self.over, self.phase == Phase::Live, dark, Message::Tool)
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: iced::Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::Closed(id))
    }

    fn subscription(&self) -> Subscription<Message> {
        let connecting = self.phase == Phase::Notice(Notice::Connecting) && !self.hidden;
        let look = lume_ui::theme::subscription().map(|look| Message::Look(Box::new(look)));
        let mut all = vec![look, event::listen_with(heard)];
        if self.options.dark {
            all.push(Subscription::run(desk::locked).map(Message::Locked));
        }
        if self.before.is_some() || connecting {
            all.push(lume_ui::anim::frames().map(|_| Message::Frame));
        }
        Subscription::batch(all)
    }
}

/// The phone's screen under the window. `None`: the window is none it can be
/// under, which is in the log.
fn under(window: &dyn window::Window) -> Option<Screen> {
    let handles = window.display_handle().and_then(|d| Ok((d.as_raw(), window.window_handle()?.as_raw())));
    let (display, handle) = handles.map_err(|e| log::error!("no window: {e}")).ok()?;
    // SAFETY: the window's, which is there until `App::close`.
    let screen = unsafe { Screen::new(display, handle, (BORDER as i32, BORDER as i32)) };
    screen.map_err(|e| log::error!("no place for the phone's screen: {e}")).ok()
}

fn heard(event: IcedEvent, _: event::Status, id: window::Id) -> Option<Message> {
    Some(match event {
        IcedEvent::Keyboard(event) => Message::Key(event),
        IcedEvent::Mouse(mouse::Event::CursorEntered) => Message::Pointer(id, true),
        IcedEvent::Mouse(mouse::Event::CursorLeft) => Message::Pointer(id, false),
        IcedEvent::Window(window::Event::Opened { .. }) => Message::Mapped(id),
        IcedEvent::Window(window::Event::Resized(size)) => Message::Sized(id, size),
        IcedEvent::Window(window::Event::Rescaled(_)) => Message::Rescaled,
        IcedEvent::Window(window::Event::Focused) => Message::Focus(id, true),
        IcedEvent::Window(window::Event::Unfocused) => Message::Focus(id, false),
        IcedEvent::Window(window::Event::Closed) => Message::Closed(id),
        IcedEvent::PlatformSpecific(PlatformSpecific::Wayland(wayland::Event::Window(
            wayland::WindowEvent::WindowState(state),
        ))) => Message::Hidden(id, state.contains(WindowState::SUSPENDED)),
        _ => return None,
    })
}

fn open_settings() {
    let mut settings = std::process::Command::new("lume-settings");
    match settings.arg("devices").spawn() {
        // Waited for, or it stays behind as a zombie.
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => log::warn!("no lume-settings: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use cosmic::Application;

    use super::*;

    fn options(args: &[&str]) -> Result<Options, String> {
        Options::read(args.iter().map(ToString::to_string))
    }

    #[test]
    fn options_are_read() {
        assert_eq!(options(&[]).unwrap().wanted, Wanted::Any);
        assert_eq!(options(&["s22"]).unwrap().wanted, Wanted::Device("s22".into()));
        let all = options(&["--serial", "R9", "--codec", "h264", "--fps", "120"]).unwrap();
        assert_eq!((all.wanted, all.codec, all.fps), (Wanted::Serial("R9".into()), Some(Codec::H264), 120));
        for bad in [&["--fps"][..], &["--fps", "9000"], &["--what"], &["a", "b"], &["--codec", "av1"]] {
            assert!(options(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_window_has_the_shape_of_the_phone() {
        let upright = window_size(SHAPE, 1.0);
        assert_eq!(upright, Size::new(374.0, 790.0));
        assert_eq!(window_size((3088, 1440), 1.0), Size::new(790.0, 374.0));
        let small = window_size(SHAPE, 0.7);
        assert!((small.width / small.height - upright.width / upright.height).abs() < 0.01);
    }

    #[test]
    fn where_there_is_no_room_it_keeps_its_shape() {
        let given = |w, h| zoom_that_fits(SHAPE, 1.0, Size::new(w, h));
        assert_eq!(given(374.0, 790.0), None);
        // Another one's rounding.
        assert_eq!(given(373.0, 790.0), None);
        let zoom = given(374.0, 700.0).unwrap();
        let fits = window_size(SHAPE, zoom);
        assert!(fits.height <= 700.0 && fits.height > 690.0, "{fits:?}");
        // It is, then.
        assert_eq!(zoom_that_fits(SHAPE, zoom, fits), None);
    }

    /// The phone may have another shape than the window opens with.
    #[test]
    fn a_window_that_opens_under_the_pointer_has_its_capsules() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        let id = window::Id::unique();
        app.core.set_main_window_id(Some(id));
        let takes = |app: &mut App, shape: (u32, u32)| {
            let _ = app.update(Message::Session(app.number, session::Event::Size(shape.0, shape.1)));
            assert!(app.bar.is_none(), "still of the size before");
            let _ = app.update(Message::Sized(id, window_size(shape, 1.0)));
            let _ = app.update(Message::Fit(app.sizes));
        };
        let _ = app.update(Message::Pointer(id, true));
        assert!(app.bar.is_some());
        takes(&mut app, (736, 1600));
        assert!(app.bar.is_some(), "the pointer is still on it");
        // Not on it, none.
        let _ = app.update(Message::Pointer(id, false));
        takes(&mut app, (1600, 736));
        assert!(app.bar.is_none());
    }

    #[test]
    fn it_is_as_large_as_the_person_made_it_wherever_there_is_room() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        app.core.set_main_window_id(Some(window::Id::unique()));
        (app.shape, app.zoom, app.wish) = (SHAPE, 1.0, 1.0);
        let goes = |app: &mut App, room| {
            app.opening = false;
            let _ = app.update(Message::Room(Some(room)));
        };
        let (large, small) = (Size::new(2864.0, 1518.0), Size::new(1904.0, 1098.0));
        goes(&mut app, room::Room::new(large, Size::new(2864.0, 1580.0), 1.0));
        assert_eq!(app.zoom, 1.0);
        let _ = app.update(Message::Pad(pad::Done::Size(iced::Point::new(10.0, 1500.0))));
        let made = app.zoom;
        assert!((1.89..1.91).contains(&made), "{made}");
        goes(&mut app, room::Room::new(small, Size::new(1904.0, 1098.0), 1.0));
        assert!(app.zoom < 1.4 && app.wish == made);
        // There it has no more to give, which changes nothing.
        let _ = app.step_zoom(1);
        assert_eq!(app.wish, made);
        // On its side too, and back.
        let _ = app.session(session::Event::Size(SHAPE.1, SHAPE.0));
        let _ = app.session(session::Event::Size(SHAPE.0, SHAPE.1));
        goes(&mut app, room::Room::new(large, Size::new(2864.0, 1580.0), 1.0));
        assert_eq!(app.zoom, made);
        // Where the compositor makes it smaller it is not made larger again and again.
        app.zoom = 1.2;
        goes(&mut app, room::Room::new(large, Size::new(2864.0, 1580.0), 1.0));
        assert_eq!(app.zoom, 1.2);
    }

    #[test]
    fn its_corner_does_not_go_past_the_end_of_the_screen() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        app.core.set_main_window_id(Some(window::Id::unique()));
        (app.shape, app.zoom, app.wish) = (SHAPE, 1.0, 1.0);
        app.room = Some(room::Room::new(Size::new(2864.0, 1518.0), Size::new(1800.0, 1000.0), 1.0));
        // To the side, where there is plenty of room.
        let _ = app.update(Message::Pad(pad::Done::Size(iced::Point::new(900.0, 790.0))));
        let tall = window_size(app.shape, app.zoom).height;
        assert!(tall <= 1000.0 && tall > 995.0, "{tall}");
        // On its side it is the other end that it comes to.
        let _ = app.session(session::Event::Size(SHAPE.1, SHAPE.0));
        for _ in 0..12 {
            let _ = app.step_zoom(1);
        }
        let wide = window_size(app.shape, app.zoom).width;
        assert!(wide <= 1800.0 && wide > 1795.0, "{wide}");
    }

    #[test]
    fn one_that_had_too_little_room_has_its_size_again_once_it_is_moved() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        app.core.set_main_window_id(Some(window::Id::unique()));
        (app.shape, app.zoom, app.wish) = (SHAPE, 1.0, 1.0);
        let at = |right: f32, down: f32| room::Room::new(Size::new(2864.0, 1518.0), Size::new(right, down), 1.0);
        // At the right end of the screen, and turned.
        app.room = Some(at(374.0, 1200.0));
        let _ = app.session(session::Event::Size(SHAPE.1, SHAPE.0));
        let small = app.zoom;
        assert!(small < 0.5 && app.wish == 1.0, "{small}");
        // Moved to where there is no more, and asked for more there: neither is a wish for less.
        let _ = app.update(Message::Room(Some(at(300.0, 1200.0))));
        let _ = app.step_zoom(1);
        assert_eq!((app.zoom, app.wish), (small, 1.0));
        // A little to the left, and to the middle.
        let _ = app.update(Message::Room(Some(at(600.0, 1200.0))));
        assert!(app.zoom > small && app.zoom < 1.0, "{}", app.zoom);
        let _ = app.update(Message::Room(Some(at(1600.0, 1200.0))));
        assert_eq!(app.zoom, 1.0);
        // It is over: neither the compositor's size nor the person's is made larger.
        for less in [0.8, 0.5] {
            app.zoom = less;
            let _ = app.update(Message::Room(Some(at(1700.0, 1200.0))));
            assert_eq!(app.zoom, less);
        }
    }

    #[test]
    fn a_phone_is_darkened_only_where_it_was_asked_for() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        assert!(!app.dark);
        for (message, what) in [
            (Message::Tool(Tool::Panel), "a button that is not there"),
            (Message::Session(app.number, session::Event::Panel(Panel::Dark)), "another window's doing"),
            (Message::Session(app.number, session::Event::Panel(Panel::Kept)), "lit by hand"),
        ] {
            let _ = app.update(message);
            assert!(!app.dark, "{what}");
        }
        assert!(App::init(Core::default(), options(&["nobody's", "--dark"]).unwrap()).0.dark);
    }

    #[test]
    fn a_phone_s_panel_that_was_lit_by_hand_is_not_darkened_again() {
        let mut app = App::init(Core::default(), options(&["nobody's", "--dark"]).unwrap()).0;
        assert!(app.dark);
        for (panel, dark) in [(Panel::Lit, true), (Panel::Dark, true), (Panel::Kept, false), (Panel::Lit, false)] {
            let _ = app.update(Message::Session(app.number, session::Event::Panel(panel)));
            assert_eq!(app.dark, dark, "{panel:?}");
        }
        // But by the button.
        let _ = app.update(Message::Tool(Tool::Panel));
        assert!(app.dark);
    }

    /// One whose phone said that it is locked. Its connection is not a real one.
    fn locked() -> App {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        let _ = app.update(Message::Session(app.number, session::Event::Locked(true)));
        assert_eq!(app.phase, Phase::Notice(Notice::Locked));
        app
    }

    fn typed(app: &mut App, text: &str) {
        let _ = app.update(Message::Typed(Secret(text.into())));
    }

    #[test]
    fn what_was_typed_is_gone_once_it_was_sent_or_nobody_is_there() {
        let mut app = locked();
        let _ = app.update(Message::Press(Press::Unlock));
        assert_eq!(app.unlocks, 0, "nothing was typed");
        typed(&mut app, "2468");
        let _ = app.update(Message::Press(Press::Unlock));
        assert_eq!((app.unlock, app.unlocks, app.typed.0.as_str()), (Unlock::Tries, 1, ""));
        // Not twice: each one counts for the phone.
        typed(&mut app, "1");
        let _ = app.update(Message::Press(Press::Unlock));
        assert_eq!((app.unlocks, app.typed.0.as_str()), (1, ""));
        app.pending = Some(Secret("2468".into()));
        let _ = app.update(Message::Session(app.number, session::Event::StillLocked(Refusal::Wrong)));
        assert_eq!((app.unlock, app.pending.is_none()), (Unlock::Wrong, true));
        typed(&mut app, "13");
        assert_eq!(app.unlock, Unlock::Asks);
        for ends in [Message::Hidden(window::Id::unique(), true), Message::Press(Press::Disconnect)] {
            let mut app = locked();
            if let Message::Hidden(id, _) = ends {
                app.core.set_main_window_id(Some(id));
            }
            typed(&mut app, "2468");
            let _ = app.update(ends);
            assert!(app.typed.0.is_empty() && app.pending.is_none());
        }
    }

    fn found(app: &mut App, name: &str, way: Way) {
        let _ = app.update(Message::Session(app.number, session::Event::Found(phone::Phone { name: name.into(), way })));
    }

    /// The one that was locked went, and another one may be the one that is found.
    #[test]
    fn what_was_typed_for_one_phone_is_for_no_other() {
        let (one, other) = (Way::Adb("B".into()), Way::Connect("A".into()));
        for (way, is_same) in [(one.clone(), true), (other, false), (Way::Adb("C".into()), false)] {
            let mut app = locked();
            found(&mut app, "B", one.clone());
            let _ = app.update(Message::Session(app.number, session::Event::Ended(Trouble::Away)));
            typed(&mut app, "2468");
            let _ = app.update(Message::Press(Press::Unlock));
            assert!(app.pending.is_some() && app.unlock == Unlock::Tries);
            found(&mut app, "A", way.clone());
            assert_eq!(app.unlock == Unlock::Tries, is_same);
            assert_eq!(app.owed(), is_same.then(|| Told::Unlock(Secret("2468".into()))));
            assert_eq!(app.owed(), None, "once");
            // Typed, and not sent yet.
            let mut app = locked();
            found(&mut app, "B", one.clone());
            typed(&mut app, "24");
            found(&mut app, "A", way);
            assert_eq!((app.typed.0.is_empty(), app.name.as_str()), (!is_same, "A"));
        }
    }

    #[test]
    fn an_app_that_is_not_to_be_seen_has_a_notice_until_it_goes() {
        let guarded = Phase::Notice(Notice::Guarded);
        let mut app = locked();
        let says = |app: &mut App, event| {
            let _ = app.update(Message::Session(app.number, event));
            app.phase
        };
        // Locked, the lock comes first.
        assert_eq!(says(&mut app, session::Event::Guarded(true)), Phase::Notice(Notice::Locked));
        assert_eq!(says(&mut app, session::Event::Showing), guarded);
        assert_eq!(says(&mut app, session::Event::Showing), guarded, "turned, it is the same app");
        // Nothing goes down on a phone that is not seen.
        let down = keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Enter),
            modified_key: keyboard::Key::Named(keyboard::key::Named::Enter),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        };
        let _ = app.update(Message::Key(down));
        assert!(app.keys_down.is_empty());
        assert_eq!(says(&mut app, session::Event::Locked(true)), Phase::Notice(Notice::Locked));
        assert_eq!(says(&mut app, session::Event::Showing), guarded);
        assert_eq!(says(&mut app, session::Event::Guarded(false)), Phase::Live);
        assert_eq!(says(&mut app, session::Event::Guarded(false)), Phase::Live);
        assert_eq!(says(&mut app, session::Event::Guarded(true)), guarded);
        assert_eq!(says(&mut app, session::Event::Ended(Trouble::Away)), Phase::Notice(Notice::Off(Why::Away)));
    }

    #[test]
    fn the_rest_of_what_was_typed_does_not_go_into_the_phone_s_apps() {
        let mut app = locked();
        typed(&mut app, "24");
        let _ = app.update(Message::Session(app.number, session::Event::Showing));
        assert!(app.phase == Phase::Live && app.is_hushed() && app.typed.0.is_empty());
        let down = input::Message::Touch { what: input::Touch::Down, id: 0, at: iced::Point::ORIGIN };
        let _ = app.update(Message::Pad(pad::Done::Told(down)));
        assert!(!app.is_hushed(), "a click is meant for the phone");
        app.hushed = Instant::now().checked_sub(HUSH);
        assert!(!app.is_hushed(), "it has stopped");
        // Nobody was typing.
        let mut app = locked();
        let _ = app.update(Message::Session(app.number, session::Event::Showing));
        assert!(!app.is_hushed());
    }

    #[test]
    fn a_phone_that_does_not_answer_is_said_to_and_may_be_asked_again() {
        let mut app = locked();
        typed(&mut app, "2468");
        let _ = app.update(Message::Press(Press::Unlock));
        let _ = app.update(Message::NoAnswer(app.unlocks - 1));
        assert_eq!(app.unlock, Unlock::Tries, "of the one before");
        let _ = app.update(Message::NoAnswer(app.unlocks));
        assert_eq!((app.unlock, app.pending.is_none()), (Unlock::Away, true));
    }

    #[test]
    fn a_locked_phone_that_went_is_looked_for_until_it_is_back() {
        let mut app = locked();
        for looks in 1..9 {
            let _ = app.update(Message::Session(app.number, session::Event::Ended(Trouble::Away)));
            assert_eq!((app.phase, app.looks), (Phase::Notice(Notice::Locked), looks));
        }
        let _ = app.update(Message::Session(app.number, session::Event::Locked(true)));
        assert_eq!(app.looks, 0);
        assert_eq!([0, 1, 2, 20, 21, 22, 40].map(|looks| look_after(looks).as_secs()), [3, 6, 12, 12, 24, 48, 60]);
        // Hidden, once it is seen again.
        let id = window::Id::unique();
        app.core.set_main_window_id(Some(id));
        let _ = app.update(Message::Hidden(id, true));
        let _ = app.update(Message::Session(app.number, session::Event::Ended(Trouble::Away)));
        assert!(app.resume && app.phase == Phase::Notice(Notice::Locked));
        // What only the person can do something about is said.
        let mut app = locked();
        let _ = app.update(Message::Session(app.number, session::Event::Ended(Trouble::NoKey)));
        assert_eq!(app.phase, Phase::Notice(Notice::Off(Why::NoKey)));
        // Turned off there, it is not begun again: neither locked nor hidden.
        for hidden in [false, true] {
            let mut app = locked();
            app.hidden = hidden;
            let _ = app.update(Message::Session(app.number, session::Event::Ended(Trouble::TurnedOff)));
            assert_eq!((app.phase, app.resume), (Phase::Notice(Notice::Off(Why::TurnedOff)), false));
        }
        // And one that was live says that it went, as ever.
        let mut app = locked();
        app.phase = Phase::Live;
        let _ = app.update(Message::Session(app.number, session::Event::Ended(Trouble::Away)));
        assert_eq!(app.phase, Phase::Notice(Notice::Off(Why::Away)));
    }

    #[test]
    fn the_relay_s_allowance_that_ran_out_ends_nothing() {
        for phase in [Phase::Live, Phase::Notice(Notice::Locked)] {
            let mut app = locked();
            app.phase = phase;
            let _ = app.update(Message::Session(app.number, session::Event::Ended(Trouble::Spent)));
            // It was begun again at once, which without a screen, as here, is all it comes to.
            assert_eq!(app.phase, Phase::Notice(Notice::Off(Why::Failed)));
        }
    }

    #[test]
    fn nobody_sees_it_behind_the_lock_of_this_computer() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        let id = window::Id::unique();
        app.core.set_main_window_id(Some(id));
        for (message, hidden) in [
            (Message::Locked(true), true),
            (Message::Hidden(id, true), true),
            (Message::Locked(false), true),
            (Message::Hidden(id, false), false),
        ] {
            let _ = app.update(message);
            assert_eq!(app.hidden, hidden);
        }
    }

    #[test]
    fn a_compositor_that_gives_less_is_not_asked_for_the_same_again() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        app.core.set_main_window_id(Some(window::Id::unique()));
        (app.shape, app.zoom, app.wish) = (SHAPE, 1.0, 1.9);
        let here = room::Room::new(Size::new(2864.0, 1518.0), Size::new(2000.0, 1200.0), 1.0);
        let _ = app.update(Message::Room(Some(here)));
        assert!(app.zoom > 1.0 && app.cramped.is_some());
        app.zoom = 1.2;
        let _ = app.update(Message::Room(Some(here)));
        assert_eq!(app.zoom, 1.2);
    }

    #[test]
    fn one_too_large_for_another_screen_is_all_on_it() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        app.core.set_main_window_id(Some(window::Id::unique()));
        (app.shape, app.zoom, app.wish) = (SHAPE, 1.9, 1.9);
        let small = Size::new(1904.0, 1098.0);
        let _ = app.update(Message::Room(Some(room::Room::new(small, Size::new(1500.0, 800.0), 1.0))));
        assert!(window_size(app.shape, app.zoom).height <= 800.0 && app.wish == 1.9);
        let _ = app.update(Message::Room(Some(room::Room::new(small, Size::new(1500.0, 1098.0), 1.0))));
        assert!(window_size(app.shape, app.zoom).height > 1090.0);
    }

    #[test]
    fn its_corner_sizes_it_within_reason() {
        assert_eq!(zoom_to(SHAPE, 374.0, 790.0, 2.0), 1.0);
        assert_eq!(zoom_to(SHAPE, 10.0, 10.0, 2.0), 0.7);
        assert_eq!(zoom_to(SHAPE, 9000.0, 10.0, 2.0), 2.0);
        // There is less room than for the least of them.
        assert_eq!(zoom_to(SHAPE, 9000.0, 10.0, 0.5), 0.5);
    }

    #[test]
    fn it_may_be_as_large_as_the_screen_upright_and_on_its_side() {
        for room in [Size::new(2864.0, 1518.0), Size::new(1904.0, 1098.0), Size::new(1200.0, 600.0)] {
            for shape in [SHAPE, (SHAPE.1, SHAPE.0), (744, 1600), (1600, 2560)] {
                let size = window_size(shape, zoom_in(shape, room));
                assert!(size.width <= room.width && size.height <= room.height, "{size:?} in {room:?}");
                // One side or the other is all of it.
                assert!(room.width - size.width < 2.0 || room.height - size.height < 2.0, "{size:?} in {room:?}");
            }
        }
        // What it could be on a 4K screen before.
        assert!(zoom_in(SHAPE, Size::new(2864.0, 1518.0)) > 1.9);
    }

    #[test]
    fn the_keys_go_through_the_sizes_and_stop_at_the_most() {
        let mut zoom = 1.0;
        let mut seen = Vec::new();
        for _ in 0..8 {
            zoom = zoom_step(zoom, 1, 1.9);
            seen.push(zoom);
        }
        assert_eq!(seen, [1.15, 1.3, 1.5, 1.75, 1.9, 1.9, 1.9, 1.9]);
        assert_eq!(zoom_step(1.9, -1, 1.9), 1.75);
        // From one between two, that the corner made.
        assert_eq!((zoom_step(1.2, 1, 1.9), zoom_step(1.2, -1, 1.9)), (1.3, 1.15));
        assert_eq!((zoom_step(0.7, -1, 1.9), zoom_step(1.6, 0, 1.9)), (0.7, 1.0));
    }

    #[test]
    fn only_a_window_that_was_made_larger_asks_the_phone_for_more() {
        let mut app = App::init(Core::default(), options(&["nobody's"]).unwrap()).0;
        let all = Size::new(2864.0, 1518.0);
        assert_eq!((app.zoom, app.fine, app.fineness()), (1.0, 1600, 1600));
        for scale in [1.0, 1.25, 4.0 / 3.0, 1.6, 2.0] {
            app.room = Some(room::Room::new(all, all, scale));
            for zoom in [0.7, 1.0] {
                app.zoom = zoom;
                assert_eq!(app.fineness(), 1600, "{zoom} at {scale}");
            }
        }
        app.room = Some(room::Room::new(all, all, 4.0 / 3.0));
        (app.zoom, app.shape) = (1.9, (SHAPE.1, SHAPE.0));
        assert!((1976..=1984).contains(&app.fineness()), "{}", app.fineness());
    }

    #[test]
    fn a_pixel_of_the_encoder_is_no_other_shape() {
        assert!(is_same_shape(SHAPE, (744, 1600)));
        assert!(is_same_shape(SHAPE, (968, 2080)));
        assert!(!is_same_shape(SHAPE, (738, 1600)));
        assert!(!is_same_shape(SHAPE, (1600, 744)));
    }
}
