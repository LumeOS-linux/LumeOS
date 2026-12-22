// SPDX-License-Identifier: GPL-3.0-or-later
//! The clipboard of the user, borrowed for a moment.
//!
//! [`Borrowed::take`] first reads all that is on it, in every format. If one of them cannot be read it
//! cannot be given back either, so nothing is borrowed and nothing is pasted. Whoever holds a
//! [`Borrowed`] gives it back by dropping it: that is one way for the end, an error, a stop and Esc twice.
//! What the user copies in the meantime is theirs and stays.
//!
//! What was there is kept in memory only and never told to anybody. Two things do not come back: who
//! owned it (it is the Dive now, so it goes when the daemon ends), and a clipboard borrowed when the
//! daemon is killed.
//!
//! A thread of its own talks to the compositor (`ext-data-control`), and stays to hand out what was
//! given back until somebody copies something else.

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::Interest;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1 as Device},
    ext_data_control_manager_v1::{self as manager, ExtDataControlManagerV1 as Manager},
    ext_data_control_offer_v1::{self as offer, ExtDataControlOfferV1 as Offer},
    ext_data_control_source_v1::{self as source, ExtDataControlSourceV1 as Source},
};

/// Longer than this, or bigger, and it is not borrowed.
const PATIENCE: Duration = Duration::from_secs(2);
const MOST_BYTES: usize = 64 << 20;
const TEXTS: [&str; 5] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "TEXT", "STRING"];
/// What password managers put beside a secret, so that no history keeps it. A diagram is none, but it does
/// not belong in a history either.
const SECRET: (&str, &str) = ("x-kde-passwordManagerHint", "secret");
/// Tells our own text apart from what somebody copies.
const OURS: &str = "application/x-lume-dive";
/// Orders of X11 that look like formats. To ask for the last one would take the data away.
const NO_FORMATS: [&str; 5] = ["TARGETS", "MULTIPLE", "TIMESTAMP", "SAVE_TARGETS", "DELETE"];

type Formats = Vec<(String, Arc<[u8]>)>;

/// How a copy that was asked for is known, and who waits for it.
type Asked = (fn(&str) -> bool, Option<oneshot::Sender<Option<String>>>);

enum Order {
    /// Puts this text on it.
    Offer(String),
    /// The next thing copied is one we asked for, when this says it is.
    Expect(fn(&str) -> bool, oneshot::Sender<Option<String>>),
}

pub(crate) struct Borrowed {
    /// Without it the thread gives the clipboard back.
    orders: mpsc::UnboundedSender<Order>,
    /// Somebody read our text.
    read: mpsc::UnboundedReceiver<()>,
}

impl Borrowed {
    pub(crate) async fn take() -> Result<Self, String> {
        crate::session::reach("clipboard")?;
        Self::take_from(|| Connection::connect_to_env().map_err(|e| e.to_string())).await
    }

    async fn take_from(connect: impl FnOnce() -> Result<Connection, String> + Send + 'static) -> Result<Self, String> {
        let (orders, orders_rx) = mpsc::unbounded_channel();
        let (read_tx, read) = mpsc::unbounded_channel();
        let (ready, is_ready) = oneshot::channel();
        std::thread::Builder::new()
            .name("dive-clipboard".into())
            .spawn(move || {
                let desk = connect().and_then(|conn| Desk::open(conn, read_tx));
                let mut desk = match desk {
                    Ok(desk) => desk,
                    Err(err) => return drop(ready.send(Err(err))),
                };
                let was = match desk.save() {
                    Ok(was) => was,
                    Err(err) => return drop(ready.send(Err(err))),
                };
                // Nobody waits for it any more: nothing was put on the clipboard yet.
                if ready.send(Ok(())).is_err() {
                    return;
                }
                let run = tokio::runtime::Builder::new_current_thread().enable_all().build();
                let _ = run.map(|run| run.block_on(desk.lend(orders_rx, was)));
            })
            .map_err(|e| e.to_string())?;
        // each format may take its time, and there may be many
        let all = tokio::time::timeout(PATIENCE * 5, is_ready).await;
        all.map_err(|_| "the clipboard does not answer".to_string())?.map_err(|_| "the clipboard thread ended".to_string())??;
        Ok(Self { orders, read })
    }

    /// Puts `text` on the clipboard.
    pub(crate) fn offer(&mut self, text: String) {
        while self.read.try_recv().is_ok() {}
        let _ = self.orders.send(Order::Offer(text));
    }

    /// Returns when somebody read what was offered. That may be a history of the clipboard and not the
    /// window it is for, so it says when to look and not that it worked.
    pub(crate) async fn was_read(&mut self, within: Duration) -> bool {
        matches!(tokio::time::timeout(within, self.read.recv()).await, Ok(Some(())))
    }

    /// Asks before the keys go out: the next text copied is ours to read when `is` says so. Any other, and
    /// silence, is `None`.
    pub(crate) fn expect(&self, is: fn(&str) -> bool, within: Duration) -> impl Future<Output = Option<String>> + use<> {
        let (reply, copied) = oneshot::channel();
        let _ = self.orders.send(Order::Expect(is, reply));
        async move { tokio::time::timeout(within, copied).await.ok()?.ok()? }
    }
}

/// What a source of ours hands out.
struct Handout {
    formats: Formats,
    read: Option<mpsc::UnboundedSender<()>>,
}

#[derive(Default)]
struct State {
    /// Offers that were announced and are of no selection yet.
    offers: Vec<(Offer, Vec<String>)>,
    /// What is on the clipboard.
    now: Option<(Offer, Vec<String>)>,
    /// It changed since somebody looked.
    changed: bool,
    /// The source of ours that is on the clipboard.
    ours: Option<Source>,
    over: bool,
}

struct Desk {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    manager: Manager,
    device: Device,
    read: mpsc::UnboundedSender<()>,
}

impl Desk {
    fn open(conn: Connection, read: mpsc::UnboundedSender<()>) -> Result<Self, String> {
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let hand = queue.handle();
        let manager: Manager = globals.bind(&hand, 1..=1, ()).map_err(|_| "this compositor does not lend the clipboard")?;
        let seat: wl_seat::WlSeat = globals.bind(&hand, 1..=1, ()).map_err(|e| e.to_string())?;
        let device = manager.get_data_device(&seat, &hand, ());
        let mut state = State::default();
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        Ok(Self { conn, queue, state, manager, device, read })
    }

    /// One format of what is on the clipboard now.
    fn receive(&self, mime: &str, most: usize) -> Result<Vec<u8>, String> {
        let (offer, _) = self.state.now.as_ref().ok_or("nothing is on the clipboard")?;
        let (from, to) = std::io::pipe().map_err(|e| e.to_string())?;
        offer.receive(mime.to_string(), to.as_fd());
        self.conn.flush().map_err(|e| e.to_string())?;
        drop(to);
        let (done, all) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let read = from.take(most as u64 + 1).read_to_end(&mut bytes);
            let _ = done.send(read.map(|_| bytes));
        });
        let bytes = all.recv_timeout(PATIENCE).map_err(|_| "a program does not hand out what it copied")?.map_err(|e| e.to_string())?;
        if bytes.len() > most { Err("what is on the clipboard is too big to be kept".into()) } else { Ok(bytes) }
    }

    /// All that is on the clipboard, in every format and in the same order.
    fn save(&mut self) -> Result<Formats, String> {
        self.state.changed = false;
        let all = self.all()?;
        // A program that ends while it hands something out leaves half of it, which looks like all of it.
        self.queue.roundtrip(&mut self.state).map_err(|e| e.to_string())?;
        if self.state.changed { Err("the clipboard changed while it was read".into()) } else { Ok(all) }
    }

    fn all(&self) -> Result<Formats, String> {
        let Some((_, mimes)) = &self.state.now else { return Ok(Vec::new()) };
        let mut room = MOST_BYTES;
        let mut all = Vec::new();
        for mime in mimes.iter().filter(|mime| !NO_FORMATS.contains(&mime.as_str())) {
            let bytes = self.receive(mime, room)?;
            room -= bytes.len();
            all.push((mime.clone(), bytes.into()));
        }
        Ok(all)
    }

    fn put(&mut self, formats: Formats, tell: bool) {
        let hand = self.queue.handle();
        // Nothing was there, so nothing is there again.
        if formats.is_empty() {
            self.device.set_selection(None);
            self.state.ours = None;
        } else {
            let mimes: Vec<String> = formats.iter().map(|(mime, _)| mime.clone()).collect();
            let source = self.manager.create_data_source(&hand, Handout { formats, read: tell.then(|| self.read.clone()) });
            mimes.into_iter().for_each(|mime| source.offer(mime));
            self.device.set_selection(Some(&source));
            self.state.ours = Some(source);
        }
        let _ = self.conn.flush();
    }

    /// Carries out orders until there is nobody to give any, and then gives `was` back.
    async fn lend(mut self, mut orders: mpsc::UnboundedReceiver<Order>, was: Formats) {
        let Ok(fd) = self.conn.as_fd().try_clone_to_owned() else { return };
        let line = std::os::unix::net::UnixStream::from(fd);
        let Ok(line) = line.set_nonblocking(true).and_then(|()| UnixStream::from_std(line)) else { return };
        let mut asked: Option<Asked> = None;
        // The user copied something: from then on the clipboard is not ours to touch.
        let mut theirs = false;
        loop {
            tokio::select! {
                biased;
                more = self.wait(&line) => if !more { return },
                order = orders.recv() => match order {
                    Some(Order::Offer(text)) if !theirs => {
                        let text: Arc<[u8]> = text.into_bytes().into();
                        let mut formats: Formats = TEXTS.iter().map(|mime| ((*mime).to_string(), Arc::clone(&text))).collect();
                        formats.push((SECRET.0.into(), SECRET.1.as_bytes().into()));
                        formats.push((OURS.into(), Vec::new().into()));
                        self.put(formats, true);
                    }
                    Some(Order::Offer(_)) => {}
                    Some(Order::Expect(is, reply)) => asked = Some((is, Some(reply))).filter(|_| !theirs),
                    None => break,
                },
            }
            theirs |= self.look(&mut asked);
        }
        // What was copied a moment ago may not have been told yet.
        if self.queue.roundtrip(&mut self.state).is_err() {
            return;
        }
        theirs |= self.look(&mut asked);
        if theirs {
            return;
        }
        self.put(was, false);
        while self.state.ours.is_some() && self.wait(&line).await {}
    }

    /// Whether something else than ours is on the clipboard now, that nobody asked for.
    fn look(&mut self, asked: &mut Option<Asked>) -> bool {
        if !std::mem::take(&mut self.state.changed) {
            return false;
        }
        let Some((_, mimes)) = &self.state.now else { return false };
        if mimes.iter().any(|mime| mime == OURS) {
            return false;
        }
        let Some((is, reply)) = asked else { return true };
        let mime = TEXTS.iter().find(|text| mimes.iter().any(|mime| mime == *text));
        let text = mime.and_then(|mime| self.receive(mime, MOST_BYTES).ok()).and_then(|bytes| String::from_utf8(bytes).ok());
        let text = text.filter(|text| is(text));
        // One that comes when nobody waits for it any more was asked for all the same.
        let theirs = text.is_none();
        if let Some(reply) = reply.take() {
            let _ = reply.send(text);
        }
        theirs
    }

    /// Handles what the compositor says, and returns after it said something. `false` when it is gone.
    async fn wait(&mut self, line: &UnixStream) -> bool {
        match self.queue.dispatch_pending(&mut self.state) {
            Ok(0) => {}
            Ok(_) => return !self.state.over,
            Err(_) => return false,
        }
        if self.conn.flush().is_err() {
            return false;
        }
        let Some(guard) = self.queue.prepare_read() else { return true };
        if line.readable().await.is_err() {
            return false;
        }
        let read = line.try_io(Interest::READABLE, || match guard.read() {
            Ok(_) => Ok(()),
            Err(WaylandError::Io(err)) => Err(err),
            Err(err) => Err(std::io::Error::other(err)),
        });
        // nothing to read after all is no error
        if read.is_err_and(|err| err.kind() != std::io::ErrorKind::WouldBlock) {
            return false;
        }
        self.queue.dispatch_pending(&mut self.state).is_ok() && !self.state.over
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<Manager, ()> for State {
    fn event(_: &mut Self, _: &Manager, _: manager::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<Device, ()> for State {
    fn event(state: &mut Self, _: &Device, event: device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            device::Event::DataOffer { id } => state.offers.push((id, Vec::new())),
            device::Event::Selection { id } => {
                let new = id.and_then(|id| state.offers.iter().position(|(offer, _)| *offer == id)).map(|at| state.offers.remove(at));
                if let Some((old, _)) = std::mem::replace(&mut state.now, new) {
                    old.destroy();
                }
                state.changed = true;
            }
            // of the middle button: not touched
            device::Event::PrimarySelection { id: Some(id) } => {
                state.offers.retain(|(offer, _)| *offer != id);
                id.destroy();
            }
            device::Event::Finished => state.over = true,
            _ => {}
        }
    }

    event_created_child!(Self, Device, [device::EVT_DATA_OFFER_OPCODE => (Offer, ())]);
}

impl Dispatch<Offer, ()> for State {
    fn event(state: &mut Self, offer: &Offer, event: offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let offer::Event::Offer { mime_type } = event
            && let Some((_, mimes)) = state.offers.iter_mut().find(|(known, _)| known == offer)
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<Source, Handout> for State {
    fn event(state: &mut Self, source: &Source, event: source::Event, handout: &Handout, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            source::Event::Send { mime_type, fd } => {
                if let Some((_, bytes)) = handout.formats.iter().find(|(mime, _)| *mime == mime_type) {
                    // Whoever reads slowly must not hold up the rest.
                    let bytes = Arc::clone(bytes);
                    std::thread::spawn(move || std::fs::File::from(fd).write_all(&bytes));
                }
                if let Some(read) = &handout.read
                    && TEXTS.contains(&mime_type.as_str())
                {
                    let _ = read.send(());
                }
            }
            source::Event::Cancelled => {
                state.ours.take_if(|ours| ours.id() == source.id());
                source.destroy();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream as Line;
    use std::sync::mpsc as std_mpsc;
    use std::time::Instant;
    use wayland_protocols::ext::data_control::v1::server::{
        ext_data_control_device_v1::{self as s_device, ExtDataControlDeviceV1 as SDevice},
        ext_data_control_manager_v1::{self as s_manager, ExtDataControlManagerV1 as SManager},
        ext_data_control_offer_v1::{self as s_offer, ExtDataControlOfferV1 as SOffer},
        ext_data_control_source_v1::{self as s_source, ExtDataControlSourceV1 as SSource},
    };
    use wayland_server::protocol::wl_seat as s_seat;
    use wayland_server::{Client, DataInit, Display, DisplayHandle, Resource, backend::ClientData};

    /// What a program copied, and how it hands it out.
    #[derive(Clone)]
    enum Content {
        Nothing,
        App(Vec<(String, Vec<u8>)>),
        /// It never answers.
        Mute(Vec<String>),
        /// It ends in the middle of the answer.
        Dies(Vec<String>),
        Client(SSource),
    }

    /// The compositor, with the clipboard and the programs around the Dive.
    struct World {
        content: Content,
        device: Option<SDevice>,
        /// How many times the Dive put something on it.
        put: usize,
    }

    struct Nobody;
    impl ClientData for Nobody {}

    /// The formats a source of the Dive announced.
    type Announced = std::sync::Mutex<Vec<String>>;

    impl World {
        fn mimes(&self) -> Vec<String> {
            match &self.content {
                Content::Nothing => Vec::new(),
                Content::App(all) => all.iter().map(|(mime, _)| mime.clone()).collect(),
                Content::Mute(mimes) | Content::Dies(mimes) => mimes.clone(),
                Content::Client(source) => source.data::<Announced>().unwrap().lock().unwrap().clone(),
            }
        }

        /// Tells the Dive what is on the clipboard now, as a compositor does after every change.
        fn tell(&self, hand: &DisplayHandle) {
            let Some(device) = &self.device else { return };
            let mimes = self.mimes();
            if mimes.is_empty() {
                return device.selection(None);
            }
            let offer = device.client().unwrap().create_resource::<SOffer, (), Self>(hand, 1, ()).unwrap();
            device.data_offer(&offer);
            mimes.into_iter().for_each(|mime| offer.offer(mime));
            device.selection(Some(&offer));
        }

        fn copy(&mut self, content: Content, hand: &DisplayHandle) {
            if let Content::Client(source) = std::mem::replace(&mut self.content, content) {
                source.cancelled();
            }
            self.tell(hand);
        }
    }

    impl wayland_server::GlobalDispatch<SManager, ()> for World {
        fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, new: wayland_server::New<SManager>, _: &(), init: &mut DataInit<'_, Self>) {
            init.init(new, ());
        }
    }

    impl wayland_server::GlobalDispatch<s_seat::WlSeat, ()> for World {
        fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, new: wayland_server::New<s_seat::WlSeat>, _: &(), init: &mut DataInit<'_, Self>) {
            init.init(new, ());
        }
    }

    impl wayland_server::Dispatch<s_seat::WlSeat, ()> for World {
        fn request(_: &mut Self, _: &Client, _: &s_seat::WlSeat, _: s_seat::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {}
    }

    impl wayland_server::Dispatch<SManager, ()> for World {
        fn request(world: &mut Self, _: &Client, _: &SManager, request: s_manager::Request, _: &(), hand: &DisplayHandle, init: &mut DataInit<'_, Self>) {
            match request {
                s_manager::Request::CreateDataSource { id } => drop(init.init(id, Announced::default())),
                s_manager::Request::GetDataDevice { id, .. } => {
                    world.device = Some(init.init(id, ()));
                    world.tell(hand);
                }
                _ => {}
            }
        }
    }

    impl wayland_server::Dispatch<SSource, Announced> for World {
        fn request(_: &mut Self, _: &Client, _: &SSource, request: s_source::Request, announced: &Announced, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
            if let s_source::Request::Offer { mime_type } = request {
                announced.lock().unwrap().push(mime_type);
            }
        }
    }

    impl wayland_server::Dispatch<SDevice, ()> for World {
        fn request(world: &mut Self, _: &Client, _: &SDevice, request: s_device::Request, _: &(), hand: &DisplayHandle, _: &mut DataInit<'_, Self>) {
            if let s_device::Request::SetSelection { source } = request {
                world.put += 1;
                world.copy(source.map_or(Content::Nothing, Content::Client), hand);
            }
        }
    }

    impl wayland_server::Dispatch<SOffer, ()> for World {
        fn request(world: &mut Self, _: &Client, _: &SOffer, request: s_offer::Request, _: &(), hand: &DisplayHandle, _: &mut DataInit<'_, Self>) {
            let s_offer::Request::Receive { mime_type, fd } = request else { return };
            match &world.content {
                Content::App(all) => {
                    let bytes = all.iter().find(|(mime, _)| *mime == mime_type).unwrap().1.clone();
                    std::thread::spawn(move || std::fs::File::from(fd).write_all(&bytes));
                }
                Content::Mute(_) => std::mem::forget(fd),
                Content::Dies(_) => {
                    std::fs::File::from(fd).write_all(b"half of ").unwrap();
                    world.copy(Content::Nothing, hand);
                }
                Content::Client(source) => source.send(mime_type, fd.as_fd()),
                Content::Nothing => {}
            }
        }
    }

    type Work = Box<dyn FnOnce(&mut World, &DisplayHandle) + Send>;

    /// A compositor of this test alone. The Dive gets its end of the connection by hand: there is no
    /// socket with a name, and nobody looks at `WAYLAND_DISPLAY`.
    struct Fake {
        work: std_mpsc::Sender<Work>,
        end: Option<Line>,
    }

    impl Fake {
        fn with(content: Content) -> Self {
            let (ours, end) = Line::pair().unwrap();
            let (work, todo) = std_mpsc::channel::<Work>();
            std::thread::spawn(move || {
                let mut display = Display::<World>::new().unwrap();
                let mut hand = display.handle();
                hand.create_global::<World, SManager, ()>(1, ());
                hand.create_global::<World, s_seat::WlSeat, ()>(1, ());
                hand.insert_client(ours, Arc::new(Nobody)).unwrap();
                let mut world = World { content, device: None, put: 0 };
                loop {
                    match todo.recv_timeout(Duration::from_millis(2)) {
                        Ok(work) => work(&mut world, &hand),
                        Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std_mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                    let _ = display.dispatch_clients(&mut world);
                    let _ = display.flush_clients();
                }
            });
            Self { work, end: Some(end) }
        }

        async fn borrow(&mut self) -> Result<Borrowed, String> {
            let end = self.end.take().unwrap();
            Borrowed::take_from(move || Connection::from_socket(end).map_err(|e| e.to_string())).await
        }

        fn ask<T: Send + 'static>(&self, work: impl FnOnce(&mut World, &DisplayHandle) -> T + Send + 'static) -> T {
            let (tx, rx) = std_mpsc::channel();
            self.work.send(Box::new(move |world, hand| drop(tx.send(work(world, hand))))).unwrap();
            rx.recv_timeout(Duration::from_secs(5)).expect("the compositor of the test answers")
        }

        fn copy(&self, content: Content) {
            self.ask(move |world, hand| world.copy(content, hand));
        }

        /// What another program gets when it pastes: every format, in order.
        fn pasted(&self) -> Vec<(String, Vec<u8>)> {
            let (mimes, whole) = self.ask(|world, _| (world.mimes(), if let Content::App(all) = &world.content { Some(all.clone()) } else { None }));
            whole.unwrap_or_else(|| {
                mimes.into_iter().map(|mime| {
                    let (mut from, to) = std::io::pipe().unwrap();
                    let wanted = mime.clone();
                    self.ask(move |world, _| if let Content::Client(source) = &world.content { source.send(wanted, to.as_fd()) });
                    let mut bytes = Vec::new();
                    from.read_to_end(&mut bytes).unwrap();
                    (mime, bytes)
                }).collect()
            })
        }

        async fn comes_back(&self, was: &[(String, Vec<u8>)]) {
            let until = Instant::now() + Duration::from_secs(5);
            while self.ask(|world, _| world.mimes()) != was.iter().map(|(mime, _)| mime.clone()).collect::<Vec<_>>() {
                assert!(Instant::now() < until, "it has {:?}", self.ask(|world, _| world.mimes()));
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // the bytes too, and not once only
            for _ in 0..2 {
                assert!(self.pasted() == was, "what came back is not what was there");
            }
        }
    }

    fn formats(all: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
        all.iter().map(|(mime, bytes)| ((*mime).to_string(), bytes.to_vec())).collect()
    }

    /// Each kind of thing somebody may have copied.
    fn things() -> Vec<(&'static str, Vec<(String, Vec<u8>)>)> {
        let big: Vec<u8> = (0..9_000_000_u32).map(|n| (n % 251) as u8).collect();
        vec![
            ("nothing", Vec::new()),
            ("a text", formats(&[("text/plain;charset=utf-8", "coração".as_bytes()), ("text/plain", b"coracao"), ("text/html", "<b>coração</b>".as_bytes())])),
            ("a picture", formats(&[("image/png", &[0x89, b'P', b'N', b'G', 0, 255, 10, 13]), ("image/bmp", &[0; 4096])])),
            ("a secret", formats(&[("text/plain;charset=utf-8", b"hunter2"), ("x-kde-passwordManagerHint", b"secret")])),
            ("files that were cut", formats(&[("x-special/gnome-copied-files", b"cut\nfile:///a"), ("text/uri-list", b"file:///a\r\n")])),
            ("an empty format", formats(&[("text/plain", b""), ("application/x-own", b"x")])),
            ("something big", vec![("image/tiff".to_string(), big)]),
        ]
    }

    #[tokio::test]
    async fn what_was_there_comes_back_in_every_format() {
        for (what, was) in things() {
            let test = async {
                let mut fake = Fake::with(if was.is_empty() { Content::Nothing } else { Content::App(was.clone()) });
                let mut borrowed = fake.borrow().await.unwrap();
                assert_eq!(fake.ask(|world, _| world.put), 0, "to look at it changes nothing");
                borrowed.offer("o diagrama".into());
                while fake.ask(|world, _| world.put) == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                let pasted = fake.pasted();
                assert!(pasted.contains(&("text/plain;charset=utf-8".into(), "o diagrama".as_bytes().to_vec())));
                assert!(pasted.contains(&("x-kde-passwordManagerHint".into(), b"secret".to_vec())));
                assert!(borrowed.was_read(Duration::from_secs(2)).await);
                drop(borrowed);
                fake.comes_back(&was).await;
            };
            tokio::time::timeout(Duration::from_secs(20), test).await.unwrap_or_else(|_| panic!("{what} took too long"));
        }
    }

    #[tokio::test]
    async fn it_comes_back_after_a_stop_and_an_error_too() {
        async fn job(mut borrowed: Borrowed, fail: bool) -> Result<(), String> {
            borrowed.offer("o diagrama".into());
            if fail {
                Err("no window")?;
            }
            std::future::pending::<()>().await;
            Ok(())
        }
        let was = things().remove(3).1;
        for fail in [true, false] {
            let test = async {
                let mut fake = Fake::with(Content::App(was.clone()));
                let task = tokio::spawn(job(fake.borrow().await.unwrap(), fail));
                while fake.ask(|world, _| world.put) == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                // a stop, Esc twice among them, ends the task wherever it is
                task.abort();
                fake.comes_back(&was).await;
            };
            tokio::time::timeout(Duration::from_secs(10), test).await.unwrap();
        }
    }

    #[tokio::test]
    async fn what_cannot_be_given_back_is_not_borrowed() {
        let mimes = || vec!["text/plain".to_string(), "image/png".to_string()];
        let big = Content::App(vec![("image/bmp".into(), vec![1; MOST_BYTES + 1])]);
        for (content, why) in [(Content::Mute(mimes()), "does not hand out"), (Content::Dies(mimes()), "changed while"), (big, "too big")] {
            let test = async {
                let mut fake = Fake::with(content);
                let err = fake.borrow().await.err().unwrap();
                assert!(err.contains(why), "{err}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert_eq!(fake.ask(|world, _| world.put), 0, "and it was not touched");
            };
            tokio::time::timeout(Duration::from_secs(15), test).await.unwrap();
        }
    }

    #[tokio::test]
    async fn what_the_user_copies_meanwhile_is_theirs() {
        let theirs = formats(&[("text/plain", b"do usuario")]);
        for asked in [false, true] {
            let test = async {
                let mut fake = Fake::with(Content::App(things().remove(1).1));
                let mut borrowed = fake.borrow().await.unwrap();
                borrowed.offer("o diagrama".into());
                while fake.ask(|world, _| world.put) == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                let copied = asked.then(|| borrowed.expect(|text| text.starts_with("cena"), Duration::from_secs(2)));
                tokio::time::sleep(Duration::from_millis(30)).await;
                fake.copy(Content::App(theirs.clone()));
                if let Some(copied) = copied {
                    assert_eq!(copied.await, None);
                }
                // nothing more goes over it, and nothing is given back over it
                borrowed.offer("outro".into());
                drop(borrowed);
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert!(fake.pasted() == theirs);
                assert_eq!(fake.ask(|world, _| world.put), 1);
            };
            tokio::time::timeout(Duration::from_secs(10), test).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_copy_that_was_asked_for_is_read_and_goes_away() {
        let was = things().remove(1).1;
        for late in [false, true] {
            let test = async {
                let mut fake = Fake::with(Content::App(was.clone()));
                let borrowed = fake.borrow().await.unwrap();
                let within = Duration::from_millis(if late { 1 } else { 2000 });
                let copied = borrowed.expect(|text| text.starts_with("cena"), within);
                let wait = tokio::spawn(copied);
                tokio::time::sleep(Duration::from_millis(50)).await;
                fake.copy(Content::App(formats(&[("text/plain;charset=utf-8", b"cena 1")])));
                assert_eq!(wait.await.unwrap(), (!late).then(|| "cena 1".to_string()));
                drop(borrowed);
                fake.comes_back(&was).await;
            };
            tokio::time::timeout(Duration::from_secs(10), test).await.unwrap();
        }
    }

    #[tokio::test]
    async fn without_a_compositor_of_its_own_a_test_borrows_nothing() {
        // whatever WAYLAND_DISPLAY says
        assert_eq!(Borrowed::take().await.err().as_deref(), Some("no clipboard in tests"));
        let (end, other) = Line::pair().unwrap();
        drop(other);
        assert!(Borrowed::take_from(move || Connection::from_socket(end).map_err(|e| e.to_string())).await.is_err());
    }
}
