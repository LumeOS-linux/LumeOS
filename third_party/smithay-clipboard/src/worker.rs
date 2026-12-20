use std::borrow::Cow;
use std::cell::RefCell;
use std::io::{Error, ErrorKind, Result};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::task::{Context, Poll};

use sctk::reexports::calloop::channel::Channel;
use sctk::reexports::calloop::ping::PingSource;
use sctk::reexports::calloop::{channel, EventLoop};
use sctk::reexports::calloop_wayland_source::WaylandSource;
use sctk::reexports::client::backend::WaylandError;
use sctk::reexports::client::globals::registry_queue_init;
use sctk::reexports::client::{Connection, EventQueue};

use crate::dnd::DndRequest;
use crate::mime::{AsMimeTypes, MimeType};
use crate::reader::Handed;
use crate::state::{State, Target};

/// Spawn a clipboard worker, which dispatches its own `EventQueue` and handles
/// clipboard requests.
pub fn spawn<T: 'static + Send + Clone>(
    name: String,
    display: Connection,
    rx_chan: Channel<Command<T>>,
    worker_replier: Sender<Result<(Vec<u8>, MimeType)>>,
) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name)
        .spawn(move || {
            worker_impl(display, rx_chan, worker_replier);
        })
        .ok()
}

/// Clipboard worker thread command.
pub enum Command<T> {
    /// Loads data for the first available mime type in the provided list.
    Load(Cow<'static, [MimeType]>, Target),
    /// Store Data with the given mime types.
    Store(Box<dyn AsMimeTypes + Send>, Target),
    #[cfg(feature = "dnd")]
    /// Init DnD
    DndRequest(DndRequest<T>),
    /// Shutdown the worker.
    Exit,
    /// Phantom data
    Phantom(PhantomData<T>),
}

/// Handle clipboard requests.
fn worker_impl<T: 'static + Clone>(
    connection: Connection,
    rx_chan: Channel<Command<T>>,
    reply_tx: Sender<Result<(Vec<u8>, MimeType)>>,
) {
    let (globals, mut event_queue) = match registry_queue_init(&connection) {
        Ok(data) => data,
        Err(_) => return,
    };

    let mut event_loop = EventLoop::<State<T>>::try_new().unwrap();
    let loop_handle = event_loop.handle();

    let mut state = match State::new(&globals, &event_queue.handle(), loop_handle.clone(), reply_tx)
    {
        Some(state) => state,
        None => return,
    };

    // lume: what is asked for waits for what came in before it.
    let commands = Commands::default();
    let asked = commands.clone();
    loop_handle
        .insert_source(rx_chan, move |event, _, _| {
            if let channel::Event::Msg(command) = event {
                asked.borrow_mut().push(command);
            }
        })
        .unwrap();

    if let Some(handed) = Handed::new(&connection) {
        let over = run_handed(
            handed,
            &connection,
            &mut event_queue,
            &mut event_loop,
            &mut state,
            &commands,
        );
        if over {
            return;
        }
    }

    WaylandSource::new(connection, event_queue).insert(loop_handle).unwrap();

    loop {
        run_commands(&commands, &mut state);
        if state.exit || event_loop.dispatch(None, &mut state).is_err() {
            break;
        }
    }
}

/// lume: what the program asked for, in order.
type Commands<T> = Rc<RefCell<Vec<Command<T>>>>;

fn run_commands<T: 'static + Clone>(commands: &Commands<T>, state: &mut State<T>) {
    for command in commands.take() {
        run_command(command, state);
    }
}

fn run_command<T: 'static + Clone>(command: Command<T>, state: &mut State<T>) {
    match command {
        Command::Exit => state.exit = true,
        Command::Store(data, target) => {
            state.store_selection(target, data);
        },
        Command::Load(mime_types, Target::Clipboard)
            if state.data_device_manager_state.is_some() =>
        {
            if let Err(err) = state.load(Target::Clipboard, &mime_types) {
                let _ = state.reply_tx.send(Err(err));
            }
        },
        Command::Load(mime_types, Target::Primary)
            if state.primary_selection_manager_state.is_some() =>
        {
            if let Err(err) = state.load(Target::Primary, &mime_types) {
                let _ = state.reply_tx.send(Err(err));
            }
        },
        Command::Load(..) => {
            let _ = state
                .reply_tx
                .send(Err(Error::new(ErrorKind::Other, "requested selection is not supported")));
        },
        #[cfg(feature = "dnd")]
        Command::DndRequest(r) => {
            state.handle_dnd_request(r);
        },
        Command::Phantom(_) => unreachable!(),
    }
}

/// lume: the loop of a clipboard that does not wait on the connection. Returns
/// whether it is over, or nobody hands it its events any more.
fn run_handed<T: 'static + Clone>(
    (handed, pinged): (Handed, PingSource),
    connection: &Connection,
    event_queue: &mut EventQueue<State<T>>,
    event_loop: &mut EventLoop<'static, State<T>>,
    state: &mut State<T>,
    commands: &Commands<T>,
) -> bool {
    event_loop.handle().insert_source(pinged, |_, _, _| {}).unwrap();
    let waker = handed.waker();

    while handed.has_reader() {
        // All that came in, read by whoever, and the waker is for the next one
        // to come.
        if let Poll::Ready(Err(_)) =
            event_queue.poll_dispatch_pending(&mut Context::from_waker(&waker), state)
        {
            return true;
        }

        // Only now. The program may ask for something as soon as it is told of
        // a click, and then this is what knows of that click: which seat, with
        // the focus or not, the serial, what there is to paste.
        run_commands(commands, state);

        match connection.flush() {
            // What is left goes with the next flush, whoever does it.
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {},
            Err(_) => return true,
            Ok(()) => {},
        }

        if state.exit || event_loop.dispatch(None, state).is_err() {
            return true;
        }
    }

    false
}
