//! lume: what each frame of each window cost, off unless `LUME_FRAME_LOG`
//! names a file.
//!
//! One line per `RedrawRequested` that got as far as the draw:
//! `<unix ms> <window> <P|U|E> <update ms> <draw ms> <present ms> <width>x<height>`,
//! `P` presented, `p` presented with some image standing in for now, `U` the
//! frame on screen was kept, `E` the present failed.
//! A thread of its own writes them, so a frame does no I/O.

use std::io::Write;
use std::sync::LazyLock;
use std::sync::mpsc::{Sender, channel};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

static SINK: LazyLock<Option<std::sync::Mutex<Sender<String>>>> =
    LazyLock::new(|| {
        let path = std::env::var_os("LUME_FRAME_LOG").filter(|p| !p.is_empty())?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        let (tx, rx) = channel::<String>();
        let _writer = std::thread::Builder::new()
            .name("lume-frame-log".into())
            .spawn(move || {
                while let Ok(line) = rx.recv() {
                    let _ = file.write_all(line.as_bytes());
                }
            })
            .ok()?;
        Some(std::sync::Mutex::new(tx))
    });

/// Whether frames are noted at all.
pub fn on() -> bool {
    SINK.is_some()
}

/// One frame: begun at `start`, updated by `updated`, drawn by `drawn`.
pub fn note(
    window: impl std::fmt::Debug,
    kind: char,
    start: Instant,
    updated: Instant,
    drawn: Instant,
    size: (u32, u32),
) {
    let Some(sink) = SINK.as_ref() else { return };
    let end = Instant::now();
    let ms = |a: Instant, b: Instant| b.saturating_duration_since(a).as_secs_f64() * 1000.0;
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or_default()
        - ms(start, end);
    let line = format!(
        "{wall:.3} {window:?} {kind} {:.3} {:.3} {:.3} {}x{}\n",
        ms(start, updated),
        ms(updated, drawn),
        ms(drawn, end),
        size.0,
        size.1,
    );
    if let Ok(tx) = sink.lock() {
        let _ = tx.send(line);
    }
}
