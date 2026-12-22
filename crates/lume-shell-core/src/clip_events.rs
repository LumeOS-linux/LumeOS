//! The clipboard agent's and the phone mirror's events (ClipEvents.qml), for
//! the clip toast. Each writes one JSON object to a file of its own in
//! `$XDG_RUNTIME_DIR`, atomically (tmp + rename):
//!
//! - `clipsync-event.json`, clipsync: `{ seq, ts (epoch ms), dir: "out"|"in",
//!   kind: "text"|"image", size, preview, image, state: "copied"|"sent"|
//!   "local"|"received"|"incoming"|"refused", to, toNames, from, fromName, reason }`.
//!   A local copy is written twice under the SAME seq: "copied", then "sent"
//!   or "local" 0.1 to 3 s later; likewise "incoming" then "received".
//! - `phone-mirror-event.json`, phone mirror helper: `{ seq, ts, kind: "mirror",
//!   state: "connecting"|"started"|"failed", name, reason, via }`, the
//!   verdict under the seq of "connecting".
//!
//! [`watch`] sleeps on one inotify descriptor, held while the stream lives.

use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use futures_util::Stream;
use rustix::fs::inotify;
use serde::{Deserialize, Deserializer};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// The files, by [`Event::source`].
const FILES: [&str; 2] = ["clipsync-event.json", "phone-mirror-event.json"];
const MIRROR: usize = 1;

/// Older than this (ms) an event is not news. At the first read: a start
/// must not replay the last one. After it, clipsync's "offline" verdict comes
/// about 3 s after its copy, under the copy's ts, and the mirror's up to 15 s.
const FIRST_AGE: i64 = 3_000;
const CLIP_AGE: i64 = 10_000;
const MIRROR_AGE: i64 = 30_000;
/// A clock this far ahead (ms) is not trusted either.
const FUTURE: i64 = -60_000;

/// A missing or null string is an empty one.
fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

fn texts<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    /// Which file it came from (seqs are only comparable within one).
    #[serde(skip)]
    pub source: usize,
    pub seq: i64,
    #[serde(default)]
    pub ts: i64,
    #[serde(default, deserialize_with = "text")]
    pub dir: String,
    #[serde(default, deserialize_with = "text")]
    pub kind: String,
    #[serde(default, deserialize_with = "text")]
    pub state: String,
    /// Characters of a text, bytes of an image.
    #[serde(default)]
    pub size: u64,
    #[serde(default, deserialize_with = "text")]
    pub preview: String,
    /// An image clip's file.
    #[serde(default, deserialize_with = "text")]
    pub image: String,
    #[serde(default, deserialize_with = "texts")]
    pub to_names: Vec<String>,
    #[serde(default, deserialize_with = "text")]
    pub from: String,
    #[serde(default, deserialize_with = "text")]
    pub from_name: String,
    #[serde(default, deserialize_with = "text")]
    pub reason: String,
    /// The mirrored phone's name.
    #[serde(default, deserialize_with = "text")]
    pub name: String,
}

impl Event {
    /// A clipboard event (settings.json `clip_toast` silences only these).
    pub fn is_clip(&self) -> bool {
        self.kind == "text" || self.kind == "image"
    }
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").filter(|s| !s.is_empty()).map_or_else(|| "/tmp".into(), PathBuf::from)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// The event in `raw` if it is news at `now`.
fn accept(raw: &str, source: usize, first: bool, now: i64) -> Option<Event> {
    let mut e: Event = serde_json::from_str(raw).ok()?;
    e.source = source;
    let age = now - e.ts;
    let limit = match source {
        _ if first => FIRST_AGE,
        MIRROR => MIRROR_AGE,
        _ => CLIP_AGE,
    };
    (FUTURE..=limit).contains(&age).then_some(e)
}

fn read(dir: &Path, source: usize, first: bool) -> Option<Event> {
    accept(&std::fs::read_to_string(dir.join(FILES[source])).ok()?, source, first, now_ms())
}

fn init_watch(dir: &Path) -> Option<AsyncFd<OwnedFd>> {
    let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).ok()?;
    inotify::add_watch(&fd, dir, inotify::WatchFlags::MOVED_TO | inotify::WatchFlags::CLOSE_WRITE).ok()?;
    // SAFETY: AsyncFd owns this OwnedFd, so the descriptor stays open and
    // unchanged for as long as it is registered on the reactor.
    unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }.ok()
}

/// Reads every queued inotify event: which of [`FILES`] was written.
fn drain(fd: &AsyncFd<OwnedFd>) -> [bool; 2] {
    let mut buf = [MaybeUninit::uninit(); 4096];
    let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
    let mut hit = [false; 2];
    loop {
        match reader.next() {
            Ok(ev) if ev.events().contains(inotify::ReadFlags::QUEUE_OVERFLOW) => hit = [true; 2],
            Ok(ev) => {
                if let Some(name) = ev.file_name() {
                    for (i, f) in FILES.iter().enumerate() {
                        hit[i] |= name.to_bytes() == f.as_bytes();
                    }
                }
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return hit,
        }
    }
}

struct Watch {
    dir: PathBuf,
    fd: Option<AsyncFd<OwnedFd>>,
    queue: std::collections::VecDeque<Event>,
}

/// Every new event, from both files. A state rewritten under the same seq
/// comes again: the toast updates in place.
pub fn watch() -> impl Stream<Item = Event> {
    futures_util::stream::unfold(None, |state: Option<Watch>| async move {
        let mut w = state.unwrap_or_else(|| {
            let dir = runtime_dir();
            // Watching before the first read, so no write falls between.
            let fd = init_watch(&dir);
            if fd.is_none() {
                log::warn!("clip events: cannot watch {}", dir.display());
            }
            let queue = (0..FILES.len()).filter_map(|i| read(&dir, i, true)).collect();
            Watch { dir, fd, queue }
        });
        loop {
            if let Some(e) = w.queue.pop_front() {
                return Some((e, Some(w)));
            }
            let fd = w.fd.as_ref()?;
            let mut guard = fd.readable().await.ok()?;
            // Cleared before the drain: a write right after it wakes us again.
            guard.clear_ready();
            let hit = drain(fd);
            for i in (0..FILES.len()).filter(|i| hit[*i]) {
                w.queue.extend(read(&w.dir, i, false));
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_797_017_720_000;

    fn clip(age: i64) -> String {
        format!(
            r#"{{"seq":7,"ts":{},"preview":"","to":["tablet"],"toNames":["Tablet"],"from":"","fromName":null,
            "reason":"","dir":"out","kind":"image","size":93060,"state":"sent","image":"/run/x.png"}}"#,
            NOW - age
        )
    }

    #[test]
    fn reads_what_clipsync_writes() {
        let e = accept(&clip(100), 0, false, NOW).unwrap();
        assert!(e.is_clip());
        assert_eq!((e.seq, e.size, e.state.as_str(), e.image.as_str()), (7, 93060, "sent", "/run/x.png"));
        assert_eq!((e.to_names, e.from_name.as_str()), (vec!["Tablet".to_string()], ""));
    }

    #[test]
    fn reads_what_the_mirror_writes() {
        let raw = format!(r#"{{"seq":3,"ts":{NOW},"kind":"mirror","state":"failed","name":"Phone","reason":"no-adb","via":""}}"#);
        let e = accept(&raw, MIRROR, false, NOW).unwrap();
        assert!(!e.is_clip());
        assert_eq!((e.source, e.name.as_str(), e.reason.as_str()), (MIRROR, "Phone", "no-adb"));
    }

    #[test]
    fn old_events_are_not_news() {
        assert!(accept(&clip(3_001), 0, true, NOW).is_none());
        assert!(accept(&clip(3_001), 0, false, NOW).is_some());
        assert!(accept(&clip(10_001), 0, false, NOW).is_none());
        assert!(accept(&clip(10_001), MIRROR, false, NOW).is_some());
        assert!(accept(&clip(-60_001), 0, false, NOW).is_none());
    }

    #[test]
    fn junk_is_ignored() {
        for raw in ["", "{", "{}", r#"{"seq":"p1","ts":1}"#] {
            assert!(accept(raw, 0, false, NOW).is_none(), "{raw}");
        }
    }
}
