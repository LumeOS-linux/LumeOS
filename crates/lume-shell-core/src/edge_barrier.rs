//! Keeps the Dock's bottom-edge barrier up on lume-comp.
//!
//! lume-comp holds the barrier only as long as the connection that set it
//! (`lume::edge_barrier` there): so the Dock keeps one connection open for
//! it. When lume-bar goes away the connection closes and the compositor drops
//! the barrier; when lume-comp goes away (a restart) the keeper connects
//! again and sends the barrier again; when lume-comp is not up yet, or does
//! not answer, it tries again, waiting longer each time up to [`RETRY_MAX`].

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use lume_wm::{WmAction, WmRequest, WmResponse};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

/// The first wait before trying again.
pub const RETRY_MIN: Duration = Duration::from_millis(250);
/// The longest wait before trying again.
pub const RETRY_MAX: Duration = Duration::from_secs(4);
/// How long lume-comp may take to answer.
const REPLY: Duration = Duration::from_secs(2);

/// What the Dock asks of the compositor.
#[derive(Debug, Clone, PartialEq)]
pub struct Barrier {
    pub enabled: bool,
    /// The ends of the held part, % of the upper output's width.
    pub a: f64,
    pub b: f64,
    /// `[a, b]` is held (true) or everything but it.
    pub inside: bool,
    /// 0 off, 1 soft, 2 firm.
    pub mode: u8,
    /// The upper outputs whose seam is held (those with a Dock at the bottom).
    pub outputs: Vec<String>,
}

impl Barrier {
    fn action(&self) -> WmAction {
        WmAction::SetEdgeBarrier {
            enabled: self.enabled,
            a: self.a,
            b: self.b,
            inside: self.inside,
            mode: self.mode,
            outputs: self.outputs.clone(),
        }
    }
}

struct Keeper {
    want: watch::Sender<Option<Barrier>>,
    /// The last barrier lume-comp said yes to, on the connection still open.
    done: watch::Receiver<Option<Barrier>>,
}

static KEEPER: OnceLock<Keeper> = OnceLock::new();

/// Hands `barrier` to the keeper (started on the first call, on the tokio
/// runtime of the caller) and waits up to `wait` for lume-comp to take it.
/// False when it has not yet: the keeper goes on trying anyway.
pub async fn keep(barrier: Barrier, wait: Duration) -> bool {
    let keeper = KEEPER.get_or_init(|| {
        let (want, want_rx) = watch::channel(None);
        let (done_tx, done) = watch::channel(None);
        tokio::spawn(run(lume_wm::lume_comp::socket_path(), want_rx, done_tx));
        Keeper { want, done }
    });
    keeper.want.send_replace(Some(barrier.clone()));
    let mut done = keeper.done.clone();
    tokio::time::timeout(wait, done.wait_for(|d| d.as_ref() == Some(&barrier)))
        .await
        .is_ok_and(|r| r.is_ok())
}

/// The keeper: one connection to `path`, kept open, carrying the barrier
/// `want` asks for; `done` tells which one lume-comp took. Ends when `want`
/// is dropped (and with it the connection, so the barrier goes).
pub async fn run(
    path: PathBuf,
    mut want: watch::Receiver<Option<Barrier>>,
    done: watch::Sender<Option<Barrier>>,
) {
    let mut wait = RETRY_MIN;
    loop {
        if want.borrow_and_update().is_none() {
            if want.changed().await.is_err() {
                return;
            }
            continue;
        }
        match UnixStream::connect(&path).await {
            Ok(stream) => match carry(stream, &mut want, &done).await {
                None => return,
                Some(true) => wait = RETRY_MIN,
                Some(false) => {}
            },
            Err(err) => log::debug!("edge barrier: lume-comp not reachable yet: {err}"),
        }
        done.send_replace(None);
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            r = want.changed() => if r.is_err() { return },
        }
        wait = (wait * 2).min(RETRY_MAX);
    }
}

/// The only negative of this crate: for the whole process, since the blocking way sends from another thread.
static NEG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn no_turn() -> Option<u64> { NEG.load(std::sync::atomic::Ordering::SeqCst).then_some(0) }

/// Sends what `want` asks on `stream` and keeps the connection, until it
/// breaks (Some: whether a barrier got through) or `want` is gone (None).
async fn carry(
    stream: UnixStream,
    want: &mut watch::Receiver<Option<Barrier>>,
    done: &watch::Sender<Option<Barrier>>,
) -> Option<bool> {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut through = false;
    loop {
        let Some(barrier) = want.borrow_and_update().clone() else {
            return Some(through);
        };
        let Ok(mut line) = serde_json::to_string(&WmRequest::Action { action: barrier.action(), turn: no_turn() }) else {
            return None;
        };
        line.push('\n');
        if write.write_all(line.as_bytes()).await.is_err() {
            return Some(through);
        }
        match tokio::time::timeout(REPLY, lines.next_line()).await {
            Ok(Ok(Some(reply))) => match serde_json::from_str::<WmResponse>(&reply) {
                Ok(r) if r.ok => {
                    through = true;
                    done.send_replace(Some(barrier));
                }
                // Refused: sending it again would not help; wait for another.
                Ok(r) => log::warn!("lume-comp refused the edge barrier: {}", r.error.unwrap_or_default()),
                Err(_) => return Some(through),
            },
            _ => return Some(through),
        }
        // A new barrier, or lume-comp gone (the connection ends).
        tokio::select! {
            r = want.changed() => if r.is_err() { return None },
            _ = lines.next_line() => return Some(through),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    fn barrier(mode: u8) -> Barrier {
        Barrier { enabled: true, a: 30.0, b: 70.0, inside: true, mode, outputs: vec!["HDMI-A-1".into()] }
    }

    async fn next_request(lines: &mut tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>) -> WmAction {
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.unwrap().unwrap().unwrap();
        match serde_json::from_str::<WmRequest>(&line).unwrap() {
            // Only the Dive says a turn.
            WmRequest::Action { action, turn: None } => action,
            other => panic!("not an action: {other:?}"),
        }
    }

    #[test] fn neg_195() { NEG.store(true, std::sync::atomic::Ordering::SeqCst); m3_the_keeper_retries_resends_and_lets_go() }

    /// M3: the barrier is only counted as set once lume-comp said yes; the
    /// keeper tries again until lume-comp is there, sends it again to a
    /// lume-comp that came back, and its connection (which keeps the barrier
    /// up in lume-comp) closes when the Dock goes.
    #[tokio::test]
    async fn m3_the_keeper_retries_resends_and_lets_go() {
        let dir = std::env::temp_dir().join(format!("lume-edge-keeper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lume-comp.sock");
        let (want, want_rx) = watch::channel(Some(barrier(2)));
        let (done_tx, mut done) = watch::channel(None);
        let keeper = tokio::spawn(run(path.clone(), want_rx, done_tx));

        // lume-comp not up yet: nothing taken.
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(*done.borrow(), None);

        // Up now: the keeper gets there by itself, and only the answer counts.
        let listener = UnixListener::bind(&path).unwrap();
        let (stream, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept()).await.unwrap().unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        assert_eq!(next_request(&mut lines).await, barrier(2).action());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*done.borrow(), None, "not taken before lume-comp answers");
        write.write_all(b"{\"ok\":true}\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), done.wait_for(|d| *d == Some(barrier(2)))).await.unwrap().unwrap();

        // A change goes on the same connection.
        want.send_replace(Some(barrier(1)));
        assert_eq!(next_request(&mut lines).await, barrier(1).action());
        write.write_all(b"{\"ok\":true}\n").await.unwrap();

        // lume-comp restarts: the connection breaks, the keeper comes back
        // with the barrier it had.
        drop((lines, write));
        let (stream, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept()).await.unwrap().unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        assert_eq!(next_request(&mut lines).await, barrier(1).action());
        write.write_all(b"{\"ok\":true}\n").await.unwrap();

        // The Dock goes: the keeper ends and its connection closes, which is
        // what makes lume-comp drop the barrier.
        drop(want);
        tokio::time::timeout(Duration::from_secs(5), keeper).await.unwrap().unwrap();
        let eof = tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.unwrap().unwrap();
        assert_eq!(eof, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M3: a barrier lume-comp refuses is not sent again and again.
    #[tokio::test]
    async fn m3_a_refused_barrier_is_not_resent() {
        let dir = std::env::temp_dir().join(format!("lume-edge-refused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lume-comp.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (want, want_rx) = watch::channel(Some(barrier(2)));
        let (done_tx, done) = watch::channel(None);
        let keeper = tokio::spawn(run(path.clone(), want_rx, done_tx));
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        next_request(&mut lines).await;
        write.write_all(b"{\"ok\":false,\"error\":\"no\"}\n").await.unwrap();
        let again = tokio::time::timeout(Duration::from_millis(600), lines.next_line()).await;
        assert!(again.is_err(), "sent again: {again:?}");
        assert_eq!(*done.borrow(), None);
        drop(want);
        keeper.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
