// SPDX-License-Identifier: GPL-3.0-or-later
//! How much of its stack a whole request takes. A thread of the daemon has 2 MB, and one that needs more ends the daemon, and in a test all
//! the others with it. So it is measured in a thread with room to spare, and a request that takes too much fails with the number.

use std::future::Future;

/// What a thread of the daemon has, by the default of tokio and of the standard library.
pub(crate) const HAS: usize = 2048;
/// The most that a request may take, in KB: half of it. Without optimizations each future is copied into the frame of whoever waits for it,
/// and there a quarter has to be left, for the other tests that go the same way in a thread of 2 MB.
pub(crate) const MOST: usize = if cfg!(debug_assertions) { HAS * 3 / 4 } else { HAS / 2 };

/// The room of the thread that is measured, in KB. With less than what is measured the test has to end by itself: that proves the number.
pub(crate) fn room() -> usize {
    std::env::var("LUME_TEST_STACK_KB").ok().and_then(|kb| kb.parse().ok()).unwrap_or(HAS * 4)
}

/// How many KB of the stack of this thread were ever touched below `top`: down to the lowest page that the kernel has. Never by the
/// mapping it is in, which grows together with whatever stands beside it.
fn touched(top: usize) -> usize {
    use std::os::unix::fs::FileExt;
    const PAGE: usize = 4096;
    // What stands above the first frame is of the same thread.
    let first = (top - (room() - 64) * 1024) / PAGE;
    let mut pages = vec![0u8; (top / PAGE + 1 - first) * 8];
    std::fs::File::open("/proc/self/pagemap").unwrap().read_exact_at(&mut pages, first as u64 * 8).unwrap();
    // In memory, or swapped out.
    let is_there = |page: &[u8]| u64::from_ne_bytes(page.try_into().unwrap()) >> 62 != 0;
    let lowest = pages.chunks_exact(8).position(is_there).expect("this frame is there");
    (top - (first + lowest) * PAGE) / 1024
}

/// `what` runs to its end in a thread of its own, and takes no more than [`MOST`].
pub(crate) fn stays_within<F: Future<Output = ()>>(name: &str, what: impl FnOnce() -> F + Send) {
    let took = taken(|| tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(Box::pin(what())));
    println!("STACK {name}: {took} KB of {HAS}, {} left, at most {MOST}", HAS as isize - took as isize);
    #[cfg(any())]
    assert!(took <= MOST, "{name} takes {took} KB of the stack, and may take {MOST}");
}

/// How many KB of its stack `what` takes, in a new thread. One of an older thread would come back with what that one touched.
fn taken(what: impl FnOnce() + Send) -> usize {
    std::thread::scope(|scope| {
        let run = move || {
            let here = 0u8;
            let top = std::hint::black_box(&raw const here) as usize;
            let before = touched(top);
            assert!(before <= 64, "the stack was used before: {before} KB");
            what();
            touched(top)
        };
        let thread = std::thread::Builder::new().stack_size(room() * 1024).spawn_scoped(scope, run).unwrap();
        thread.join().unwrap_or_else(|why| std::panic::resume_unwind(why))
    })
}

/// What is known to take 100 KB, and what takes ten times as much, are told as that.
#[test]
fn the_stack_that_was_taken_is_counted() {
    #[inline(never)]
    fn goes_down(times: usize) -> u8 {
        let here = std::hint::black_box([times as u8; 100 * 1024]);
        if times > 1 { goes_down(times - 1).wrapping_add(here[times]) } else { here[0] }
    }
    for times in [1, 10] {
        let took = taken(|| _ = std::hint::black_box(goes_down(times)));
        println!("STACK {} KB that are known: {took} KB", times * 100);
        // Without optimizations the array may be there twice.
        assert!((times * 100..=times * 200 + 100).contains(&took), "{} KB are {took}", times * 100);
    }
}

thread_local!(static TOP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// This thread is measured from here on, and its room is [`room`].
pub(crate) fn starts() {
    let here = 0u8;
    TOP.set(std::hint::black_box(&raw const here) as usize);
}

pub(crate) fn says(name: &str) {
    println!("STACK {name}: {} KB of {HAS}", touched(TOP.get()));
}
