// Copyright 2025 System76 <info@system76.com>
// SPDX-License-Identifier: MPL-2.0

use std::os::raw::c_int;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::Thread;
use std::time::{Duration, Instant};

const M_MMAP_THRESHOLD: c_int = -3;

unsafe extern "C" {
    fn malloc_trim(pad: usize);

    fn mallopt(param: c_int, value: c_int) -> c_int;
}

#[inline]
pub fn trim(pad: usize) {
    unsafe {
        malloc_trim(pad);
    }
}

/// How long with nothing done counts as rest.
const REST: Duration = Duration::from_secs(2);

/// A program that never rests (a clock, an equalizer) still gives its memory
/// back this often.
const LONGEST: Duration = Duration::from_secs(30);

static DONE: AtomicU64 = AtomicU64::new(0);
static DUE: AtomicBool = AtomicBool::new(false);

/// lume: something was done, after which there may be memory to give back. It
/// is given back once the program comes to rest.
///
/// [`trim`] goes through every free block of every thread and hands its pages
/// to the kernel, which clears them again when they are next used: after each
/// message, that was part of every frame of an animation.
pub fn trim_at_rest() {
    DONE.fetch_add(1, Ordering::Relaxed);

    if !DUE.swap(true, Ordering::AcqRel)
        && let Some(worker) = worker()
    {
        worker.unpark();
    }
}

fn worker() -> Option<&'static Thread> {
    static WORKER: OnceLock<Option<Thread>> = OnceLock::new();

    WORKER
        .get_or_init(|| {
            std::thread::Builder::new()
                .name("malloc-trim".into())
                .stack_size(64 * 1024)
                .spawn(trim_whenever_due)
                .inspect_err(|error| tracing::warn!(?error, "memory will not be given back"))
                .ok()
                .map(|worker| worker.thread().clone())
        })
        .as_ref()
}

fn trim_whenever_due() {
    loop {
        while !DUE.load(Ordering::Acquire) {
            std::thread::park();
        }
        let since = Instant::now();
        loop {
            let done = DONE.load(Ordering::Relaxed);
            std::thread::sleep(REST);
            if DONE.load(Ordering::Relaxed) == done || since.elapsed() >= LONGEST {
                break;
            }
        }
        // First: what is done from here on asks for another one.
        DUE.store(false, Ordering::Release);
        trim(0);
    }
}

/// Prevents glibc from hoarding memory via memory fragmentation.
#[inline]
pub fn limit_mmap_threshold(threshold: i32) {
    unsafe {
        mallopt(M_MMAP_THRESHOLD, threshold as c_int);
    }
}
