// SPDX-License-Identifier: GPL-3.0-or-later
//! Children that must not outlive this process: the long-lived watchers
//! (`pactl subscribe` and the like). Dropping their handle kills them, but a
//! process that is killed, or crashes, drops nothing: the kernel does it
//! then (PR_SET_PDEATHSIG). Sixty-one orphans of killed test bars once
//! filled pipewire-pulse's 64 clients, and the session lost its volume.
//!
//! The kernel sends that signal when the THREAD that made the child ends,
//! not the process. So one thread makes them all, and it never ends: called
//! from a runtime's blocking pool, a child would die with its idle thread.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::{Mutex, OnceLock, mpsc};

type Job = Box<dyn FnOnce() + Send>;

static MAKER: OnceLock<Option<Mutex<mpsc::Sender<Job>>>> = OnceLock::new();

/// Runs `make` on the thread that makes the tied children, and waits for it.
pub fn on_maker<T: Send + 'static>(make: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    let maker = MAKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new().name("lume-children".into()).spawn(move || {
            while let Ok(job) = rx.recv() {
                job();
            }
        });
        thread.ok().map(|_| Mutex::new(tx))
    });
    let gone = || io::Error::other("no thread to make children on");
    let (tx, rx) = mpsc::channel();
    let job: Job = Box::new(move || {
        let _ = tx.send(make());
    });
    maker.as_ref().ok_or_else(gone)?.lock().unwrap_or_else(|e| e.into_inner()).send(job).map_err(|_| gone())?;
    rx.recv().map_err(|_| gone())
}

/// The child dies (SIGKILL) with the thread that spawns it: only for a
/// command spawned inside [`on_maker`].
pub fn tie(command: &mut Command) {
    let parent = std::process::id();
    // SAFETY: prctl and getppid are async-signal-safe and nothing allocates.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            // The parent went before the call above: no signal will come.
            if libc::getppid() as u32 != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// `command.spawn()`, the child tied to this process.
pub fn spawn(mut command: Command) -> io::Result<std::process::Child> {
    on_maker(move || {
        tie(&mut command);
        command.spawn()
    })?
}
