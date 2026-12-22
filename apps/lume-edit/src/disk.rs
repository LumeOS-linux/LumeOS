// SPDX-License-Identifier: GPL-3.0-only
//! What may wait for a disk, away from the window.

/// Runs `work` on a thread of its own. The runtime waits for the threads of
/// its pool (`spawn_blocking`) when the app quits, and a disk that hangs would
/// hold the window until then; nobody waits for this one.
/// None if it panicked.
pub async fn away<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tell, told) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tell.send(work());
    });
    told.await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn quitting_does_not_wait_for_the_disk() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        assert_eq!(runtime.block_on(away(|| 1)), Some(1));
        let since = Instant::now();
        let hangs = away(|| std::thread::sleep(Duration::from_secs(20)));
        runtime.block_on(async { tokio::time::timeout(Duration::from_millis(50), hangs).await.unwrap_err() });
        drop(runtime);
        assert!(since.elapsed() < Duration::from_secs(10));
    }
}
