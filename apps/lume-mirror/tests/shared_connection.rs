//! Several `Backend`s on one connection, each on a thread of its own, as in every program of
//! LumeOS (the toolkit's, the renderer's, the clipboard's): an event of one carries an object
//! that another frees at that moment. It took the bar down when a screen went off, with
//! `wl_surface.leave(wl_output)` on one thread and `wl_output.release` on the other.
//!
//! In a file, so a process, of its own: what it looks for is a crash.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use wayland_backend::client::Backend;
use wayland_client::protocol::{wl_compositor, wl_output, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};

const ROUNDS: usize = 20_000;
/// `enter`s of the one output waiting on the surface's queue when it is freed.
const WAITING: usize = 32;
const COMPOSITOR: u32 = 1;
const OUTPUT: u32 = 2;

fn event(object: u32, opcode: u16, args: &[u32]) -> Vec<u8> {
    let size = 8 + 4 * args.len() as u32;
    let mut out = [object, size << 16 | u32::from(opcode)].to_vec();
    out.extend_from_slice(args);
    out.into_iter().flat_map(u32::to_ne_bytes).collect()
}

/// As much of a compositor as this needs: a new output is entered by the surface at once, many
/// times, and an id that is freed is given back.
fn compositor(mut socket: UnixStream) {
    let (mut outputs, mut surface) = (Vec::new(), 0);
    let (mut buffer, mut chunk) = (Vec::new(), [0u8; 4096]);
    let mut registries = Vec::new();
    loop {
        let Ok(read @ 1..) = socket.read(&mut chunk) else {
            return;
        };
        buffer.extend_from_slice(&chunk[..read]);
        let mut at = 0;
        while buffer.len() >= at + 8 {
            let word = |i: usize| u32::from_ne_bytes(buffer[at + i * 4..][..4].try_into().unwrap());
            let (object, size, opcode) = (word(0), (word(1) >> 16) as usize, word(1) & 0xffff);
            if buffer.len() < at + size {
                break;
            }
            let last = word(size / 4 - 1);
            let mut answer = Vec::new();
            match opcode {
                // wl_display.get_registry
                1 if object == 1 => registries.push(last),
                // wl_registry.bind(name, interface, version, id)
                0 if registries.contains(&object) => {
                    if word(2) == OUTPUT {
                        outputs.push(last);
                        for _ in 0..WAITING {
                            answer.extend(event(surface, 0, &[last]));
                        }
                        // wl_output.scale: the end of what a new output brings
                        answer.extend(event(last, 3, &[1]));
                    }
                }
                // wl_output.release, the first request of it
                0 if outputs.contains(&object) => {
                    outputs.retain(|id| *id != object);
                    answer.extend(event(1, 1, &[object]));
                }
                // wl_compositor.create_surface
                0 => surface = last,
                _ => {}
            }
            if socket.write_all(&answer).is_err() {
                return;
            }
            at += size;
        }
        buffer.drain(..at);
    }
}

struct Program {
    entered: Arc<AtomicUsize>,
    scales: usize,
}

delegate_noop!(Program: ignore wl_registry::WlRegistry);
delegate_noop!(Program: ignore wl_compositor::WlCompositor);

impl Dispatch<wl_surface::WlSurface, ()> for Program {
    fn event(
        program: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        program.entered.fetch_add(1, Ordering::Relaxed);
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Program {
    fn event(
        program: &mut Self,
        _: &wl_output::WlOutput,
        _: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        program.scales += 1;
    }
}

unsafe extern "C" {
    fn mallopt(param: i32, value: i32) -> i32;
}
const M_PERTURB: i32 = -6;

#[test]
fn an_object_freed_on_one_thread_is_in_an_event_of_another() {
    // what is freed is written over at once, so that a read of it is seen
    unsafe { mallopt(M_PERTURB, 0xa5) };

    let (ours, theirs) = UnixStream::pair().unwrap();
    let server = std::thread::spawn(move || compositor(theirs));

    let toolkit = Connection::from_socket(ours).unwrap();
    let mut outputs: EventQueue<Program> = toolkit.new_event_queue();
    let display = toolkit.backend().display_ptr();
    let shell = Connection::from_backend(unsafe { Backend::from_foreign_display(display) });
    let mut surfaces: EventQueue<Program> = shell.new_event_queue();

    let compositor: wl_compositor::WlCompositor = shell
        .display()
        .get_registry(&surfaces.handle(), ())
        .bind(COMPOSITOR, 4, &surfaces.handle(), ());
    let _surface = compositor.create_surface(&surfaces.handle(), ());
    let registry = toolkit.display().get_registry(&outputs.handle(), ());
    toolkit.flush().unwrap();

    let entered = Arc::new(AtomicUsize::new(0));
    let (ready, done) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
    let thread = std::thread::spawn({
        let (ready, done, entered) = (ready.clone(), done.clone(), entered.clone());
        move || {
            let mut program = Program { entered, scales: 0 };
            for _ in 0..ROUNDS {
                ready.wait();
                surfaces.dispatch_pending(&mut program).unwrap();
                done.wait();
            }
        }
    });

    let mut program = Program {
        entered: entered.clone(),
        scales: 0,
    };
    for round in 0..ROUNDS {
        let output: wl_output::WlOutput = registry.bind(OUTPUT, 4, &outputs.handle(), ());
        while program.scales == round {
            outputs.blocking_dispatch(&mut program).unwrap();
        }
        ready.wait();
        // not always at the same point of the other thread's work
        for _ in 0..round % 512 {
            std::hint::spin_loop();
        }
        output.release();
        done.wait();
        toolkit.flush().unwrap();
    }
    thread.join().unwrap();
    assert!(
        entered.load(Ordering::Relaxed) > ROUNDS,
        "no event was seen: {entered:?}"
    );
    drop((registry, outputs, shell, toolkit));
    server.join().unwrap();
}
