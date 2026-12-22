//! One session with the phone: finding it, connecting, its screen and what it
//! is told. Two threads while it lasts, both asleep unless there is something
//! to carry. The interface holds a [`Session`] and hears [`Event`]s.
//!
//! Hidden, the phone stops encoding and the decoder is let go, but the
//! connection stays, so that the picture is back at once. The interface ends
//! the session if it stays hidden.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cosmic::iced::futures::channel::mpsc::UnboundedSender;

use crate::decoder::Decoder;
use crate::input::Message;
use crate::link::{self, Codec, Control, Hangup, Quality, Seen, Video};
use crate::phone::{self, Trouble, Wanted};
use crate::screen::Screen;

/// The phone's side ends when it hears nothing for 35 s.
const PING: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub enum Event {
    /// It is there; its name.
    Found(String),
    Locked(bool),
    /// The size of its screen, as it is turned.
    Size(u32, u32),
    /// The first picture since it was not shown is on the screen.
    Showing,
    Ended(Trouble),
}

/// What the two threads and the interface share.
struct Shared {
    /// Nobody wants it anymore.
    over: AtomicBool,
    paused: AtomicBool,
    decoder: Mutex<Option<Decoder>>,
    hangup: Mutex<Option<Hangup>>,
}

impl Shared {
    fn decoder(&self) -> std::sync::MutexGuard<'_, Option<Decoder>> {
        self.decoder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hang_up(&self) {
        self.over.store(true, Ordering::Relaxed);
        self.hangup.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}

/// Ends when it is dropped.
pub struct Session {
    shared: Arc<Shared>,
    screen: Screen,
    tell: Sender<Message>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Taking the decoder and the socket down can wait for the GPU or for
        // adb: not on the thread of the interface.
        let shared = self.shared.clone();
        shared.over.store(true, Ordering::Relaxed);
        std::thread::spawn(move || {
            shared.hang_up();
            shared.decoder().take();
        });
    }
}

impl Session {
    pub fn start(wanted: Wanted, quality: Quality, screen: Screen, events: UnboundedSender<Event>) -> Session {
        let shared = Arc::new(Shared {
            over: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            decoder: Mutex::new(None),
            hangup: Mutex::new(None),
        });
        let (tell, told) = channel();
        let (ours, on) = (shared.clone(), screen.clone());
        let started = std::thread::Builder::new().name("lume-mirror-link".into()).spawn(move || {
            let trouble = run(&wanted, quality, &on, &events, &ours, told).err().unwrap_or(Trouble::Away);
            ours.hang_up();
            ours.decoder().take();
            log::info!("session over: {trouble:?}");
            let _ = events.unbounded_send(Event::Ended(trouble));
        });
        if let Err(e) = started {
            log::error!("no thread for the session: {e}");
        }
        Session { shared, screen, tell }
    }

    /// As dropping it, but the phone and adb have heard of it when this is
    /// back: for the end of the program.
    pub fn end(self) {
        self.shared.hang_up();
    }

    pub fn tell(&self, message: Message) {
        // It may just have ended: it said so, or is about to.
        let _ = self.tell.send(message);
    }

    /// Whether the phone's screen is to come or not.
    pub fn show(&self, shown: bool) {
        self.shared.paused.store(!shown, Ordering::Release);
        self.tell(Message::Stream(shown));
        if !shown {
            let shared = self.shared.clone();
            let screen = self.screen.clone();
            std::thread::spawn(move || {
                // Held while we look: it may be wanted again by now, and the
                // decoder there is already the next one.
                let mut decoder = shared.decoder();
                if shared.paused.load(Ordering::Acquire) {
                    decoder.take();
                    screen.forget();
                }
            });
        }
    }
}

fn run(
    wanted: &Wanted,
    quality: Quality,
    screen: &Screen,
    events: &UnboundedSender<Event>,
    shared: &Arc<Shared>,
    told: Receiver<Message>,
) -> Result<(), Trouble> {
    let stopped = || shared.over.load(Ordering::Relaxed);
    let phone = phone::find(wanted)?;
    let _ = events.unbounded_send(Event::Found(phone.name.clone()));
    if stopped() {
        return Err(Trouble::Stopped);
    }
    let link = link::connect(&phone, quality)?;
    *shared.hangup.lock().unwrap_or_else(PoisonError::into_inner) = Some(link.hangup);
    if stopped() {
        return Err(Trouble::Stopped);
    }
    let control = link.control;
    let ends = shared.clone();
    std::thread::Builder::new().name("lume-mirror-tell".into()).spawn(move || {
        tell(control, &told, &ends);
        ends.hang_up();
    })?;
    let ended = watch(link.video, quality.codec, screen, events, shared);
    if stopped() { Err(Trouble::Stopped) } else { ended }
}

/// Tells the phone what it is told, and that we are there.
fn tell(mut control: Control, told: &Receiver<Message>, shared: &Shared) {
    loop {
        let message = match told.recv_timeout(PING) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => Message::Ping,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if shared.over.load(Ordering::Relaxed) {
            return;
        }
        if let Err(e) = control.send(&message.bytes()) {
            log::info!("the phone no longer listens: {e}");
            return;
        }
    }
}

/// Shows what comes, until nothing does.
fn watch(
    mut video: Video,
    mut codec: Codec,
    screen: &Screen,
    events: &UnboundedSender<Event>,
    shared: &Shared,
) -> Result<(), Trouble> {
    loop {
        match video.next()? {
            Seen::Locked(locked) => {
                if locked {
                    shared.decoder().take();
                }
                let _ = events.unbounded_send(Event::Locked(locked));
            }
            Seen::Size(width, height) => {
                let _ = events.unbounded_send(Event::Size(width, height));
            }
            Seen::Codec(written) => codec = written,
            Seen::Config(config) => {
                let mut decoder = shared.decoder();
                // What was on its way when we stopped looking.
                if shared.paused.load(Ordering::Acquire) || shared.over.load(Ordering::Relaxed) {
                    continue;
                }
                // The encoder is a new one: turned, unlocked or shown again.
                decoder.take();
                let tell = events.clone();
                let mut new = Decoder::new(codec, screen, move || {
                    let _ = tell.unbounded_send(Event::Showing);
                })
                .map_err(Trouble::Failed)?;
                new.configure(config);
                *decoder = Some(new);
            }
            Seen::Picture { key, data } => {
                if let Some(decoder) = shared.decoder().as_mut() {
                    decoder.decode(key, &data).map_err(Trouble::Failed)?;
                }
            }
        }
    }
}
