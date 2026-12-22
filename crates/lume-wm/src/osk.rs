// SPDX-License-Identifier: GPL-3.0-or-later
//! The on-screen keyboard's connection to `lume-comp` (F80): one, kept open
//! for as long as the keyboard runs. The compositor tells on it when the
//! keyboard is to show and for what kind of field ([`OskState`]); the keyboard
//! types on it ([`Link`]). Only the installed `lume-keyboard` is let in.
//!
//! - It attaches first (`osk_attach`): lume-comp knows the keyboard's surface
//!   by the process attached, so there is none before [`News::State`].
//! - The answers come in the order of the requests, events in between.
//! - Lost, it connects again: at once, then further and further apart
//!   ([`FIRST_RETRY`] to [`LAST_RETRY`]). What is asked meanwhile is dropped,
//!   never typed later into who knows what.
//! - At rest it sleeps on the socket: no timer.
//!
//! What is typed is not logged, at any level, and the line that carries it is
//! wiped once sent.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

use crate::protocol::{WmAction, WmLayerGeometry, WmLayerKeep, WmRequest};

/// The namespace of the keyboard's layer surface.
pub const NAMESPACE: &str = "lume_keyboard";

pub const FIRST_RETRY: Duration = Duration::from_millis(250);
pub const LAST_RETRY: Duration = Duration::from_secs(60);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// The text field that has the focus.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OskField {
    /// `normal`, `password`, `digits`… (text-input-v3's purposes).
    #[serde(default)]
    pub purpose: String,
    /// Nothing typed in it may be shown again or kept.
    #[serde(default = "yes")]
    pub secret: bool,
}

fn yes() -> bool {
    true
}

/// Where the text cursor was when the event was sent, logical pixels of its
/// output.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct OskCursor {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// What the keyboard is to do now.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct OskState {
    pub show: bool,
    /// None: not known, and to be taken for a secret one.
    #[serde(default)]
    pub field: Option<OskField>,
    /// The output to show it on.
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub cursor: Option<OskCursor>,
}

impl OskState {
    pub fn secret(&self) -> bool {
        self.field.as_ref().is_none_or(|f| f.secret)
    }

    /// The field takes numbers.
    pub fn numbers(&self) -> bool {
        self.field.as_ref().is_some_and(|f| matches!(f.purpose.as_str(), "digits" | "number" | "phone" | "pin"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum News {
    State(OskState),
    /// `lume-comp` went away, or let the keyboard go: nothing is known.
    Gone,
}

/// A modifier held with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mod {
    Ctrl,
    Alt,
    Super,
    Shift,
}

/// A request of the keyboard's own. No `Debug`: it has what is typed.
#[derive(Serialize)]
#[serde(tag = "op")]
enum Request<'a> {
    #[serde(rename = "osk_attach")]
    Attach,
    #[serde(rename = "osk_text")]
    Text { text: &'a str },
    #[serde(rename = "osk_key")]
    Key { key: &'a str, mods: &'a [Mod] },
    #[serde(rename = "osk_dismiss")]
    Dismiss,
}

/// Whether the `lume-comp` running has the on-screen keyboard. One from before
/// it runs on after an update, until the user signs out: what works the
/// keyboard is not to look alive then. None: could not ask.
pub async fn supported() -> Option<bool> {
    supported_at(&crate::lume_comp::socket_path()).await
}

/// Asks with a request that only the keyboard itself may make: refused to
/// anybody else, and nothing done, where it is known.
async fn supported_at(path: &Path) -> Option<bool> {
    let ask = async {
        let mut stream = BufReader::new(UnixStream::connect(path).await?);
        stream.get_mut().write_all(line_of(&Request::Dismiss)?.as_bytes()).await?;
        let mut line = String::new();
        stream.read_line(&mut line).await?;
        io::Result::Ok(line)
    };
    let line = tokio::time::timeout(ANSWER_TIMEOUT, ask).await.ok()?.ok()?;
    let answer: serde_json::Value = serde_json::from_str(&line).ok()?;
    let error = answer.get("error")?.as_str()?;
    if error.starts_with("refused: ") {
        Some(true)
    } else if error.contains("unknown variant `osk_dismiss`") {
        Some(false)
    } else {
        None
    }
}

/// Who waits for an answer.
enum Waits {
    Attach,
    /// Nobody: only a refusal is told, by the name of what was asked.
    Nobody(&'static str),
    Asker(oneshot::Sender<String>),
}

struct Ask {
    line: Zeroizing<String>,
    waits: Waits,
}

/// The way to `lume-comp`, for as many as need it.
#[derive(Clone)]
pub struct Link {
    asks: mpsc::UnboundedSender<Ask>,
}

/// One line. As long as it can get from the start: a string that grows leaves
/// what it had behind.
fn line_of(request: &impl Serialize) -> io::Result<Zeroizing<String>> {
    let mut line = Zeroizing::new(Vec::with_capacity(2048));
    serde_json::to_writer(&mut *line, request).map_err(io::Error::other)?;
    line.push(b'\n');
    String::from_utf8(std::mem::take(&mut *line)).map(Zeroizing::new).map_err(|_| io::Error::other("not UTF-8"))
}

impl Link {
    fn ask(&self, request: &impl Serialize, waits: Waits) {
        if let Ok(line) = line_of(request) {
            let _ = self.asks.send(Ask { line, waits });
        }
    }

    /// Types `text` (no control characters).
    pub fn text(&self, text: &str) {
        self.ask(&Request::Text { text }, Waits::Nobody("osk_text"));
    }

    /// Taps `key`: a name (`BackSpace`, `Return`…), or a character with a
    /// modifier that makes a shortcut of it.
    pub fn key(&self, key: &str, mods: &[Mod]) {
        self.ask(&Request::Key { key, mods }, Waits::Nobody("osk_key"));
    }

    /// The user put the keyboard away.
    pub fn dismiss(&self) {
        self.ask(&Request::Dismiss, Waits::Nobody("osk_dismiss"));
    }

    /// The keyboard follows the `finger` that is down on it (its `wl_touch`
    /// id), or the pointer's button, `keep` of it always on the screen, until
    /// it is let go.
    pub fn follow(&self, keep: WmLayerKeep, finger: Option<i32>) {
        let action = WmAction::MoveLayer { namespace: NAMESPACE.into(), keep: Some(keep), finger };
        self.ask(&WmRequest::Action { action }, Waits::Nobody("move_layer"));
    }

    /// Where the keyboard's surface is.
    pub async fn geometry(&self) -> io::Result<WmLayerGeometry> {
        let (tx, rx) = oneshot::channel();
        self.ask(&WmRequest::LayerGeometry { namespace: NAMESPACE.into() }, Waits::Asker(tx));
        let line = tokio::time::timeout(ANSWER_TIMEOUT, rx)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lume-comp did not answer"))?
            .map_err(|_| io::Error::new(io::ErrorKind::NotConnected, "not connected to lume-comp"))?;
        crate::lume_comp::layer_geometry_from(&line)
    }
}

/// The keyboard's connection to the default `lume-comp` socket. Ends when the
/// receiver is dropped.
pub fn connect() -> (Link, mpsc::UnboundedReceiver<News>) {
    connect_at(crate::lume_comp::socket_path())
}

/// [`connect`] to `path`.
pub fn connect_at(path: PathBuf) -> (Link, mpsc::UnboundedReceiver<News>) {
    let (news, rx) = mpsc::unbounded_channel();
    let (asks, mut asked) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut retry = FIRST_RETRY;
        loop {
            let attached = serve(&path, &mut asked, &news).await;
            if news.is_closed() {
                return;
            }
            if attached {
                retry = FIRST_RETRY;
                if news.send(News::Gone).is_err() {
                    return;
                }
            }
            let again = tokio::time::sleep(retry);
            tokio::pin!(again);
            loop {
                tokio::select! {
                    () = &mut again => break,
                    () = news.closed() => return,
                    // Dropped: whoever waits is told there is no connection.
                    ask = asked.recv() => if ask.is_none() { return },
                }
            }
            retry = (retry * 2).min(LAST_RETRY);
        }
    });
    (Link { asks }, rx)
}

/// An answer to a request, as far as this reads it.
#[derive(Deserialize)]
struct Answer {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
}

/// One connection, to its end. Whether the keyboard was let in.
async fn serve(path: &Path, asked: &mut mpsc::UnboundedReceiver<Ask>, news: &mpsc::UnboundedSender<News>) -> bool {
    let Ok(stream) = UnixStream::connect(path).await else { return false };
    let (reader, mut writer) = stream.into_split();
    let Ok(attach) = line_of(&Request::Attach) else { return false };
    if writer.write_all(attach.as_bytes()).await.is_err() {
        return false;
    }
    let mut waiting = VecDeque::from([Waits::Attach]);
    let mut attached = false;
    let mut lines = BufReader::new(reader).lines();
    loop {
        tokio::select! {
            () = news.closed() => return attached,
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { return attached };
                if line.trim_start().starts_with(r#"{"event":"#) {
                    if let Some(state) = event(&line)
                        && news.send(News::State(state)).is_err()
                    {
                        return attached;
                    }
                    continue;
                }
                match waiting.pop_front() {
                    Some(Waits::Asker(asker)) => {
                        let _ = asker.send(line);
                    }
                    Some(waits) => {
                        let answer = serde_json::from_str::<Answer>(&line).unwrap_or(Answer { ok: false, error: None });
                        let why = answer.error.as_deref().unwrap_or("no reason given");
                        match waits {
                            Waits::Attach if answer.ok => attached = true,
                            Waits::Attach => {
                                log::warn!("lume-comp does not take this keyboard: {why}");
                                return false;
                            }
                            Waits::Nobody(what) if !answer.ok => log::debug!("lume-comp: {what}: {why}"),
                            _ => {}
                        }
                    }
                    None => log::debug!("lume-comp answered what was not asked"),
                }
            }
            ask = asked.recv() => {
                let Some(ask) = ask else { return attached };
                if writer.write_all(ask.line.as_bytes()).await.is_err() {
                    return attached;
                }
                waiting.push_back(ask.waits);
            }
        }
    }
}

/// The state in an `osk` event; None for another's.
fn event(line: &str) -> Option<OskState> {
    #[derive(Deserialize)]
    struct Event {
        event: String,
        #[serde(flatten)]
        state: OskState,
    }
    match serde_json::from_str::<Event>(line) {
        Ok(e) if e.event == "osk" => Some(e.state),
        Ok(_) => None,
        Err(_) => {
            // `show` is what every event of another kind has not.
            log::debug!("lume-comp: an event this keyboard does not know");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;
    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

    struct Comp {
        lines: tokio::io::Lines<BufReader<OwnedReadHalf>>,
        writer: OwnedWriteHalf,
    }

    impl Comp {
        async fn accept(listener: &UnixListener) -> Comp {
            let (reader, writer) = listener.accept().await.unwrap().0.into_split();
            Comp { lines: BufReader::new(reader).lines(), writer }
        }

        async fn hears(&mut self) -> String {
            tokio::time::timeout(Duration::from_secs(5), self.lines.next_line()).await.expect("a request").unwrap().unwrap()
        }

        async fn says(&mut self, line: &str) {
            self.writer.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        }
    }

    fn socket(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("lume-osk-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    const SHOW: &str = r#"{"event":"osk","show":true,"field":{"purpose":"password","secret":true},"output":"DP-1","cursor":{"x":10,"y":20.5,"width":1,"height":18}}"#;

    #[test]
    fn what_is_not_known_of_a_field_is_a_secret() {
        let s = event(SHOW).unwrap();
        assert!(s.show && s.secret() && !s.numbers());
        assert_eq!((s.output.as_deref(), s.cursor.unwrap().y), (Some("DP-1"), 20.5));
        let of = |field: &str| event(&format!(r#"{{"event":"osk","show":true,"field":{field}}}"#)).unwrap();
        assert!(of("null").secret());
        assert!(of(r#"{"purpose":"normal"}"#).secret());
        let digits = of(r#"{"purpose":"digits","secret":false}"#);
        assert!(!digits.secret() && digits.numbers());
        // As lume-comp said it before `output` and `cursor`.
        assert!(event(r#"{"event":"osk","show":false,"field":null}"#).is_some());
        assert_eq!(event(r#"{"event":"state","state":{}}"#), None);
    }

    #[tokio::test]
    async fn a_compositor_from_before_the_keyboard_is_told_apart() {
        let path = socket("supported");
        assert_eq!(supported_at(&path).await, None);
        let listener = UnixListener::bind(&path).unwrap();
        for (says, supported) in [
            (r#"{"ok":false,"error":"refused: only the on-screen keyboard"}"#, Some(true)),
            (r#"{"ok":false,"error":"unknown variant `osk_dismiss`, expected one of `snapshot`, `action` at line 1 column 19"}"#, Some(false)),
            (r#"{"ok":false,"error":"busy"}"#, None),
            ("{", None),
        ] {
            let comp = async {
                let mut comp = Comp::accept(&listener).await;
                assert_eq!(comp.hears().await, r#"{"op":"osk_dismiss"}"#);
                comp.says(says).await;
            };
            assert_eq!(tokio::join!(supported_at(&path), comp).0, supported, "{says}");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_requests_are_the_contracts() {
        let line = |r: &dyn Fn() -> io::Result<Zeroizing<String>>| r().unwrap().trim_end().to_string();
        assert_eq!(line(&|| line_of(&Request::Attach)), r#"{"op":"osk_attach"}"#);
        assert_eq!(line(&|| line_of(&Request::Text { text: "ç\"" })), r#"{"op":"osk_text","text":"ç\""}"#);
        assert_eq!(
            line(&|| line_of(&Request::Key { key: "BackSpace", mods: &[Mod::Ctrl, Mod::Super] })),
            r#"{"op":"osk_key","key":"BackSpace","mods":["ctrl","super"]}"#
        );
        assert_eq!(line(&|| line_of(&Request::Dismiss)), r#"{"op":"osk_dismiss"}"#);
    }

    #[tokio::test]
    async fn it_attaches_first_and_answers_come_in_order_among_events() {
        let path = socket("order");
        let listener = UnixListener::bind(&path).unwrap();
        let (link, mut news) = connect_at(path.clone());
        let mut comp = Comp::accept(&listener).await;
        assert_eq!(comp.hears().await, r#"{"op":"osk_attach"}"#);
        comp.says(r#"{"ok":true}"#).await;
        comp.says(SHOW).await;
        assert!(matches!(news.recv().await, Some(News::State(s)) if s.show));
        link.text("a");
        let asked = tokio::spawn({
            let link = link.clone();
            async move { link.geometry().await }
        });
        assert_eq!(comp.hears().await, r#"{"op":"osk_text","text":"a"}"#);
        assert_eq!(comp.hears().await, r#"{"op":"layer_geometry","namespace":"lume_keyboard"}"#);
        comp.says(r#"{"ok":false,"error":"refused: the screen is locked"}"#).await;
        comp.says(r#"{"event":"osk","show":false,"field":null}"#).await;
        comp.says(r#"{"ok":true,"layer":{"namespace":"lume_keyboard","output":"DP-1","x":7,"y":8,"width":9,"height":10}}"#).await;
        let g = asked.await.unwrap().unwrap();
        assert_eq!((g.output.as_str(), g.x, g.y), ("DP-1", 7, 8));
        assert!(matches!(news.recv().await, Some(News::State(s)) if !s.show));
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn lost_it_comes_back_and_types_nothing_of_what_was_asked_meanwhile() {
        let path = socket("lost");
        let listener = UnixListener::bind(&path).unwrap();
        let (link, mut news) = connect_at(path.clone());
        let mut comp = Comp::accept(&listener).await;
        comp.hears().await;
        comp.says(r#"{"ok":true}"#).await;
        comp.says(SHOW).await;
        news.recv().await;
        drop(comp);
        assert_eq!(news.recv().await, Some(News::Gone));
        link.text("lost");
        assert!(link.geometry().await.is_err());
        let mut comp = Comp::accept(&listener).await;
        assert_eq!(comp.hears().await, r#"{"op":"osk_attach"}"#);
        comp.says(r#"{"ok":true}"#).await;
        link.dismiss();
        assert_eq!(comp.hears().await, r#"{"op":"osk_dismiss"}"#);
        let _ = std::fs::remove_file(path);
    }

    /// Refused, or nobody there: further and further apart, up to a minute.
    #[tokio::test(start_paused = true)]
    async fn it_waits_longer_each_time() {
        let path = socket("wait");
        let listener = UnixListener::bind(&path).unwrap();
        let (_link, _news) = connect_at(path.clone());
        let mut last = tokio::time::Instant::now();
        let mut waits = Vec::new();
        for _ in 0..12 {
            let mut comp = Comp { ..Comp::accept(&listener).await };
            let now = tokio::time::Instant::now();
            waits.push(now - last);
            last = now;
            comp.lines.next_line().await.unwrap();
            comp.says(r#"{"ok":false,"error":"refused"}"#).await;
        }
        assert!(waits[1] >= FIRST_RETRY && waits[1] < FIRST_RETRY * 2, "{waits:?}");
        assert!(waits.windows(2).skip(1).all(|w| w[1] + Duration::from_millis(20) >= w[0]), "{waits:?}");
        let most = *waits.last().unwrap();
        assert!(most >= LAST_RETRY && most < LAST_RETRY + Duration::from_secs(1), "{waits:?}");
        let _ = std::fs::remove_file(path);
    }
}
