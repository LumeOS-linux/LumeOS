//! One session with the phone: finding it, connecting, its screen and what it
//! is told. Two threads while it lasts, both asleep unless there is something
//! to carry. The interface holds a [`Session`] and hears [`Event`]s.
//!
//! Hidden, the phone stops encoding and the decoder is let go, but the
//! connection stays, so that the picture is back at once. The interface ends
//! the session if it stays hidden.
//!
//! A decoder that fails gives way to the next ([`decoder::next`]), for the
//! rest of the session: the phone is asked for its picture once more. It says so
//! itself, as a phone that shows nothing new sends nothing to notice it by.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use cosmic::iced::futures::channel::mpsc::UnboundedSender;

use crate::decoder::{self, Decoder};
use crate::input::Message;
use crate::link::{self, Codec, Control, Hangup, Quality, Seen, Video};
use crate::phone::{self, Pick, Trouble, Wanted};
use crate::screen::Screen;

/// The phone's side ends when it hears nothing for 35 s.
const PING: Duration = Duration::from_secs(10);
/// How long the last things said may take to be on their way.
const LAST_WORDS: Duration = Duration::from_millis(200);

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
    /// Nobody wants it anymore: nothing new is shown, or begun.
    leaving: AtomicBool,
    /// The connection is gone.
    over: AtomicBool,
    paused: AtomicBool,
    decoder: Mutex<Option<Decoder>>,
    hangup: Mutex<Option<Hangup>>,
    tell: Mutex<Sender<Message>>,
    /// The GPU's decoder failed.
    on_cpu: AtomicBool,
    /// Nothing here reads H.265: the phone was asked for H.264.
    plain: AtomicBool,
    /// Its screen was here at least once.
    seen: AtomicBool,
    /// What ended it, if not the connection.
    failure: Mutex<Option<String>>,
}

impl Shared {
    fn new(tell: Sender<Message>) -> Shared {
        Shared {
            leaving: AtomicBool::new(false),
            over: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            decoder: Mutex::new(None),
            hangup: Mutex::new(None),
            tell: Mutex::new(tell),
            on_cpu: AtomicBool::new(false),
            plain: AtomicBool::new(false),
            seen: AtomicBool::new(false),
            failure: Mutex::new(None),
        }
    }

    fn decoder(&self) -> std::sync::MutexGuard<'_, Option<Decoder>> {
        self.decoder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hang_up(&self) {
        self.over.store(true, Ordering::Relaxed);
        self.hangup.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    /// Once what was said before is on its way: the phone lets go of what was
    /// held by itself, too, but that takes it longer.
    fn hang_up_after_last_words(&self) {
        let is_connected = || self.hangup.lock().unwrap_or_else(PoisonError::into_inner).is_some();
        self.tell(Message::Bye);
        let since = Instant::now();
        while is_connected() && !self.over.load(Ordering::Relaxed) && since.elapsed() < LAST_WORDS {
            std::thread::sleep(Duration::from_millis(4));
        }
        self.hang_up();
    }

    fn tell(&self, message: Message) {
        // It may just have ended: it said so, or is about to.
        let _ = self.tell.lock().unwrap_or_else(PoisonError::into_inner).send(message);
    }

    /// The decoder `id` can do no more. Not on a thread of its own: it goes here.
    fn decoder_failed(&self, id: u64, why: String) {
        let mut decoder = self.decoder();
        // One that has gone already.
        if decoder.as_ref().is_none_or(|d| d.id() != id) {
            return;
        }
        let codec = decoder.take().map_or(Codec::H264, |d| d.codec());
        drop(decoder);
        if self.decoder_is_lost(codec, why, decoder::has) {
            self.hang_up();
        }
    }

    /// Whether that is the end: there was no other one left.
    fn decoder_is_lost(&self, codec: Codec, why: String, has: impl Fn(Codec, bool) -> bool) -> bool {
        let Some((codec, on_cpu)) = decoder::next(codec, self.on_cpu.load(Ordering::Relaxed), has) else {
            *self.failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
            return true;
        };
        log::warn!("{why}: {codec:?} on the {} from here on", if on_cpu { "CPU" } else { "GPU" });
        self.on_cpu.store(on_cpu, Ordering::Relaxed);
        self.plain.store(codec == Codec::H264, Ordering::Relaxed);
        self.tell(Message::Again { plain: codec == Codec::H264 });
        false
    }
}

/// Ends when it is dropped.
pub struct Session {
    shared: Arc<Shared>,
    screen: Screen,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Taking the decoder and the socket down can wait for the GPU or for
        // adb: not on the thread of the interface.
        let shared = self.shared.clone();
        shared.leaving.store(true, Ordering::Relaxed);
        std::thread::spawn(move || {
            shared.decoder().take();
            shared.hang_up_after_last_words();
        });
    }
}

impl Session {
    pub fn start(wanted: Wanted, how: Pick, quality: Quality, screen: Screen, events: UnboundedSender<Event>) -> Session {
        let (tell, told) = channel();
        let shared = Arc::new(Shared::new(tell));
        let (ours, on) = (shared.clone(), screen.clone());
        let started = std::thread::Builder::new().name("lume-mirror-link".into()).spawn(move || {
            let trouble = run(&wanted, &how, quality, &on, &events, &ours, told).err().unwrap_or(Trouble::Away);
            ours.hang_up();
            ours.decoder().take();
            log::info!("session over: {trouble:?}");
            let _ = events.unbounded_send(Event::Ended(trouble));
        });
        if let Err(e) = started {
            log::error!("no thread for the session: {e}");
        }
        Session { shared, screen }
    }

    /// As dropping it, but the phone and adb have heard of it when this is
    /// back: for the end of the program.
    pub fn end(self) {
        self.shared.leaving.store(true, Ordering::Relaxed);
        self.shared.hang_up_after_last_words();
    }

    pub fn tell(&self, message: Message) {
        self.shared.tell(message);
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
    how: &Pick,
    quality: Quality,
    screen: &Screen,
    events: &UnboundedSender<Event>,
    shared: &Arc<Shared>,
    told: Receiver<Message>,
) -> Result<(), Trouble> {
    let stopped = || shared.leaving.load(Ordering::Relaxed);
    let phone = phone::find(wanted, how)?;
    let _ = events.unbounded_send(Event::Found(phone.name.clone()));
    if stopped() {
        return Err(Trouble::Stopped);
    }
    let mut told = told;
    for attempt in 1.. {
        let link = link::connect(&phone, quality)?;
        *shared.hangup.lock().unwrap_or_else(PoisonError::into_inner) = Some(link.hangup);
        if stopped() {
            return Err(Trouble::Stopped);
        }
        let control = link.control;
        let ends = shared.clone();
        let teller = std::thread::Builder::new().name("lume-mirror-tell".into()).spawn(move || {
            tell(control, &told, &ends);
            ends.hang_up();
            told
        })?;
        let ended = watch(link.video, quality.codec, screen, events, shared);
        if stopped() {
            return Err(Trouble::Stopped);
        }
        let failure = shared.failure.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Err(trouble) = ended else { return Ok(()) };
        let seen = shared.seen.load(Ordering::Relaxed);
        if !is_worth_another(attempt, failure.as_deref(), &trouble, seen) {
            return Err(ended_by(failure, trouble, seen));
        }
        log::info!("cut before its first picture, once more: {trouble:?}");
        shared.hang_up();
        // It may be waiting for something to say.
        shared.tell(Message::Bye);
        told = teller.join().map_err(|_| Trouble::Failed("what tells the phone is gone".into()))?;
        // That was for the one before.
        while told.try_recv().is_ok() {}
        shared.decoder().take();
        shared.over.store(false, Ordering::Relaxed);
        if shared.paused.load(Ordering::Acquire) {
            shared.tell(Message::Stream(false));
        }
    }
    unreachable!("the last attempt has an end")
}

/// How often to connect until there is a picture.
const ATTEMPTS: u32 = 3;

/// Whether to connect once more: the connection was cut before there was
/// anything to see, as on a network that is slow.
fn is_worth_another(attempt: u32, failure: Option<&str>, trouble: &Trouble, seen: bool) -> bool {
    attempt < ATTEMPTS && failure.is_none() && !seen && matches!(trouble, Trouble::Failed(_))
}

/// What to say about the end of a connection. One that worked was cut: the
/// cable is out, or the phone went.
fn ended_by(failure: Option<String>, trouble: Trouble, seen: bool) -> Trouble {
    match (failure, trouble) {
        (Some(why), _) => Trouble::Failed(why),
        (None, Trouble::Failed(why)) if seen => {
            log::info!("the phone is gone: {why}");
            Trouble::Away
        }
        (None, trouble) => trouble,
    }
}

/// Tells the phone what it is told, and that we are there.
fn tell(mut control: Control, told: &Receiver<Message>, shared: &Shared) {
    loop {
        let message = match told.recv_timeout(PING) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => Message::Ping,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if message == Message::Bye || shared.over.load(Ordering::Relaxed) {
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
    shared: &Arc<Shared>,
) -> Result<(), Trouble> {
    let mut made = 0;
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
                if shared.paused.load(Ordering::Acquire) || shared.leaving.load(Ordering::Relaxed) {
                    continue;
                }
                // From before it was asked for the other.
                if codec == Codec::H265 && shared.plain.load(Ordering::Relaxed) {
                    decoder.take();
                    continue;
                }
                // The encoder is a new one: turned, unlocked or shown again.
                decoder.take();
                made += 1;
                let (tell, fails, id) = (events.clone(), Arc::downgrade(shared), made);
                let shows = Arc::downgrade(shared);
                let showing = move || {
                    if let Some(shared) = shows.upgrade() {
                        shared.seen.store(true, Ordering::Relaxed);
                    }
                    let _ = tell.unbounded_send(Event::Showing);
                };
                let failed = move |why| {
                    // Said on a thread of its own, which would wait for itself.
                    if let Some(shared) = fails.upgrade() {
                        std::thread::spawn(move || shared.decoder_failed(id, why));
                    }
                };
                let on_cpu = shared.on_cpu.load(Ordering::Relaxed);
                match Decoder::new(id, codec, on_cpu, screen, showing, failed) {
                    Ok(mut new) => {
                        new.configure(config);
                        *decoder = Some(new);
                    }
                    Err(why) if shared.decoder_is_lost(codec, why.clone(), decoder::has) => return Err(Trouble::Failed(why)),
                    Err(_) => {}
                }
            }
            Seen::Picture { key, data } => {
                if let Some(decoder) = shared.decoder().as_mut() {
                    decoder.decode(key, &data);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decoder_gives_way_to_the_next_and_the_failure_of_the_last_is_told() {
        let (tell, told) = channel();
        let shared = Shared::new(tell);
        // All but libav's for H.265.
        let has = |codec, on_cpu| !(codec == Codec::H265 && on_cpu);
        let state = || (shared.plain.load(Ordering::Relaxed), shared.on_cpu.load(Ordering::Relaxed));
        assert!(!shared.decoder_is_lost(Codec::H265, "the driver".into(), has));
        // The phone shows nothing new by itself: it is asked to.
        assert_eq!(told.try_recv(), Ok(Message::Again { plain: true }));
        assert_eq!(state(), (true, false));
        assert!(!shared.decoder_is_lost(Codec::H264, "the driver".into(), has));
        assert_eq!(told.try_recv(), Ok(Message::Again { plain: true }));
        assert_eq!(state(), (true, true));
        assert!(shared.failure.lock().unwrap().is_none());
        assert!(shared.decoder_is_lost(Codec::H264, "the CPU".into(), has));
        assert_eq!(shared.failure.lock().unwrap().as_deref(), Some("the CPU"));
        assert!(told.try_recv().is_err());
    }

    #[test]
    fn a_failure_of_one_that_is_gone_is_nobodys() {
        let (tell, told) = channel();
        let shared = Shared::new(tell);
        shared.decoder_failed(1, "late".into());
        assert!(told.try_recv().is_err() && !shared.on_cpu.load(Ordering::Relaxed));
    }

    #[test]
    fn a_cable_that_is_pulled_out_is_no_failure_of_the_screen() {
        let cut = || Trouble::Failed("end of file".into());
        assert_eq!(ended_by(None, cut(), true), Trouble::Away);
        // It came, and went before there was a picture.
        assert_eq!(ended_by(None, cut(), false), cut());
        assert_eq!(ended_by(Some("no decoder".into()), cut(), true), Trouble::Failed("no decoder".into()));
        assert_eq!(ended_by(None, Trouble::Shizuku, true), Trouble::Shizuku);
    }

    #[test]
    fn one_that_is_cut_before_its_picture_is_tried_again_and_not_for_ever() {
        let cut = Trouble::Failed("end of file".into());
        assert!(is_worth_another(1, None, &cut, false) && is_worth_another(2, None, &cut, false));
        assert!(!is_worth_another(ATTEMPTS, None, &cut, false));
        // It worked: it was unplugged. Or it is no use: nothing here decodes it, or it is away.
        assert!(!is_worth_another(1, None, &cut, true));
        assert!(!is_worth_another(1, Some("no decoder"), &cut, false));
        assert!(!is_worth_another(1, None, &Trouble::Away, false));
    }

    #[test]
    fn who_never_connected_is_not_waited_for() {
        let (tell, _told) = channel();
        let since = Instant::now();
        Shared::new(tell).hang_up_after_last_words();
        assert!(since.elapsed() < LAST_WORDS / 2);
    }
}
