//! Puts a text in the field that has the keyboard: an emoji picked, or what was
//! dictated.
//!
//! `lume-comp` does it (`insert_text`), as text where the program takes text.
//! It never goes by a virtual keyboard of ours there: wtype's first character
//! has the key code of Escape, and a page takes it for that.
//!
//! Two lines come back. The first says whether it was taken, the second whether
//! all of it went in. A text that may have gone in is never sent again: it is
//! put on the clipboard, and that is said. The text itself is never logged.

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lume_wm::CompositorKind;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::Instant;

/// What `lume-comp` takes at once, in bytes.
const MOST: usize = 48 * 1024;
/// The longest line it reads: a longer one it answers by hanging up.
const LINE: usize = 64 * 1024;
/// How long the first line may take.
const ANSWER: Duration = Duration::from_secs(3);
/// And the second: the longest text takes half a minute, by keys.
const WHOLE: Duration = Duration::from_secs(120);
/// How long the keyboard may be nobody's after a card of ours closes.
const FOCUS: Duration = Duration::from_millis(500);
const FOCUS_STEP: Duration = Duration::from_millis(50);

/// `lume-comp` said that it takes texts from this very bar.
static IS_TAKEN: AtomicBool = AtomicBool::new(false);

/// What became of a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    /// All of it is in the field.
    In,
    /// The compositor is older than `insert_text`: none of it went.
    Unknown,
    /// Not all of it is in the field.
    Not(Why),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// None of it went in.
    Refused,
    /// None of it went in: nothing has the keyboard.
    NoField,
    /// The keyboard went to something else half way, or a key of it was held.
    InPart,
    /// It may have gone in, all, some or none.
    Unsure,
}

impl Why {
    fn told(self) -> &'static str {
        match self {
            Self::Refused => "It could not be typed here. It is on the clipboard.",
            Self::NoField => "No field had the keyboard. It is on the clipboard.",
            Self::InPart => "Only part of it was typed. All of it is on the clipboard.",
            Self::Unsure => "It may not have been typed. It is on the clipboard.",
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct First {
    ok: bool,
    reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Second {
    done: bool,
    reason: Option<String>,
}

/// Whether [`text`] can put it in the field, and not only on the clipboard.
pub fn is_there() -> bool {
    IS_TAKEN.load(Ordering::Relaxed) || has_wtype()
}

fn has_wtype() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(crate::voice::probe_typer)
}

/// Tells `lume-comp` who asks. It reads the bar's own file then, while the one
/// that runs is still the one on the disk; for when the bar starts.
pub async fn begin() {
    if lume_wm::detect_compositor() == CompositorKind::LumeComp {
        present(&lume_wm::lume_comp::socket_path()).await;
    }
}

/// Puts `text` in the field that has the keyboard, or on the clipboard where
/// that cannot be, and says so.
pub async fn text(text: String) {
    let sent = if lume_wm::detect_compositor() == CompositorKind::LumeComp {
        send(&lume_wm::lume_comp::socket_path(), &text, WHOLE).await
    } else {
        Sent::Unknown
    };
    match sent {
        Sent::In => {}
        Sent::Unknown if has_wtype() => by_wtype(&text).await,
        // Without wtype it always was the clipboard, and nothing was said.
        Sent::Unknown => crate::voice::copy_to_clipboard(text).await,
        Sent::Not(why) => {
            log::warn!("insert: {why:?}");
            crate::voice::copy_to_clipboard(text).await;
            let args = ["-a", "LumeOS", "Text copied", why.told()];
            if let Err(err) = crate::detached::run("notify-send", &args, b"").await {
                log::warn!("insert: notify-send: {err}");
            }
        }
    }
}

/// `text` on stdin: not in the arguments, which anybody may read.
async fn by_wtype(text: &str) {
    match crate::detached::run("wtype", &["-"], text.as_bytes()).await {
        Ok(done) if done.status.success() => {}
        Ok(done) => log::warn!("insert: wtype exited with {}", done.status),
        Err(err) => log::warn!("insert: wtype: {err}"),
    }
}

/// Whether the compositor at `path` takes texts from this bar.
async fn present(path: &Path) -> bool {
    let asked = async {
        let mut line = ask(UnixStream::connect(path).await.ok()?, &serde_json::json!({"op": "insert_text_ready"})).await?;
        read::<First>(&mut line.0).await
    };
    let is_taken = matches!(tokio::time::timeout(ANSWER, asked).await, Ok(Some(First { ok: true, .. })));
    IS_TAKEN.store(is_taken, Ordering::Relaxed);
    is_taken
}

type Line = (Lines<BufReader<OwnedReadHalf>>, OwnedWriteHalf);

/// `request` on a connection; `None` if it was not all sent.
async fn ask(on: UnixStream, request: &serde_json::Value) -> Option<Line> {
    let (read, mut write) = on.into_split();
    write.write_all(format!("{request}\n").as_bytes()).await.ok()?;
    // Both halves live on: the compositor takes a closed one for a bar that is gone.
    Some((BufReader::new(read).lines(), write))
}

async fn read<T: serde::de::DeserializeOwned>(lines: &mut Lines<BufReader<OwnedReadHalf>>) -> Option<T> {
    serde_json::from_str(&lines.next_line().await.ok()??).ok()
}

/// Asks the compositor at `path` to put `text` in the field, `whole` at most.
async fn send(path: &Path, text: &str, whole: Duration) -> Sent {
    let request = serde_json::json!({"op": "insert_text", "text": text});
    if text.len() > MOST || request.to_string().len() >= LINE {
        return Sent::Not(Why::Refused);
    }
    let until = Instant::now() + FOCUS;
    let mut is_known = false;
    loop {
        // Nobody there: nothing was sent.
        let Ok(on) = UnixStream::connect(path).await else { return Sent::Not(Why::Refused) };
        let first = async {
            let mut line = ask(on, &request).await?;
            let first = read::<First>(&mut line.0).await?;
            Some((first, line))
        };
        // No answer, or one that is not to be read: it may be typing already.
        let Ok(Some((first, mut line))) = tokio::time::timeout(ANSWER, first).await else {
            return Sent::Not(Why::Unsure);
        };
        if first.ok {
            return match tokio::time::timeout(whole, read::<Second>(&mut line.0)).await {
                Ok(Some(Second { done: true, .. })) => Sent::In,
                Ok(Some(Second { reason: Some(_), .. })) => Sent::Not(Why::InPart),
                _ => Sent::Not(Why::Unsure),
            };
        }
        match first.reason.as_deref() {
            None => return Sent::Unknown,
            // `busy` is another one of ours that is still going in.
            Some("no_focus" | "busy") if Instant::now() < until => tokio::time::sleep(FOCUS_STEP).await,
            Some("no_focus") => return Sent::Not(Why::NoField),
            // It started again since the bar told it who this is.
            Some("not_the_bar") if !is_known => {
                is_known = true;
                if !present(path).await {
                    return Sent::Not(Why::Refused);
                }
            }
            // `locked`, `too_long`, and whatever else none of it went in for.
            Some(_) => return Sent::Not(Why::Refused),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU32;
    use std::sync::{Arc, Mutex};
    use tokio::net::UnixListener;

    /// What the compositor does at a connection.
    #[derive(Clone, Copy)]
    enum Does {
        Says(&'static [&'static str]),
        /// Says these, and closes only when the bar has.
        SaysAndWaits(&'static [&'static str]),
    }
    use Does::{Says, SaysAndWaits};

    const READY: Does = Says(&[r#"{"ok":true}"#]);
    const IN: Does = Says(&[r#"{"ok":true,"how":"text"}"#, r#"{"done":true,"typed":4}"#]);
    const NO_FOCUS: Does = Says(&[r#"{"ok":false,"reason":"no_focus"}"#]);
    const NOT_THE_BAR: Does = Says(&[r#"{"ok":false,"reason":"not_the_bar"}"#]);

    /// A compositor that does `all`, a connection each, and the last one for as
    /// long as it is asked. What it was asked comes in the list.
    fn compositor(all: &'static [Does]) -> (PathBuf, Arc<Mutex<Vec<String>>>) {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lume-insert-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lume-comp.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = asked.clone();
        tokio::spawn(async move {
            for n in 0.. {
                let Ok((stream, _)) = listener.accept().await else { return };
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                let Ok(Some(line)) = lines.next_line().await else { continue };
                heard.lock().unwrap().push(line);
                let does = all[n.min(all.len() - 1)];
                let (Says(answers) | SaysAndWaits(answers)) = does;
                for said in answers {
                    write.write_all(format!("{said}\n").as_bytes()).await.unwrap();
                }
                if matches!(does, SaysAndWaits(_)) {
                    let _ = lines.next_line().await;
                }
            }
        });
        (path, asked)
    }

    async fn sent(all: &'static [Does]) -> (Sent, Vec<String>) {
        let (path, asked) = compositor(all);
        let sent = send(&path, "olá 👍🏽", FOCUS).await;
        let asked = asked.lock().unwrap().clone();
        (sent, asked)
    }

    #[tokio::test]
    async fn a_text_goes_whole_and_once() {
        let (sent, asked) = sent(&[IN]).await;
        assert_eq!(sent, Sent::In);
        let [asked] = &asked[..] else { panic!("asked {} times", asked.len()) };
        let asked: serde_json::Value = serde_json::from_str(asked).unwrap();
        assert_eq!(asked, serde_json::json!({"op": "insert_text", "text": "olá 👍🏽"}));
    }

    /// The one that matters: a text in twice is worse than one on the clipboard.
    #[tokio::test]
    async fn what_may_have_gone_in_is_never_sent_again() {
        for all in [
            // Taken, and the line falls before the second answer.
            &[Says(&[r#"{"ok":true,"how":"keys"}"#])] as &[_],
            // It falls before the first.
            &[Says(&[])],
            // Taken, and then nothing more.
            &[SaysAndWaits(&[r#"{"ok":true,"how":"keys"}"#])],
            // Nothing for three seconds.
            &[SaysAndWaits(&[])],
            &[Says(&["no such words"])],
            &[Says(&[r#"{"ok":true}"#, r#"{"done":false}"#])],
        ] {
            let (sent, asked) = sent(all).await;
            assert_eq!((sent, asked.len()), (Sent::Not(Why::Unsure), 1));
        }
    }

    #[tokio::test]
    async fn one_that_stops_half_way_is_told_and_not_ended() {
        for half in [
            &[Says(&[r#"{"ok":true}"#, r#"{"done":false,"reason":"focus_changed","typed":9}"#])],
            &[Says(&[r#"{"ok":true}"#, r#"{"done":false,"reason":"key_held","typed":9}"#])],
        ] {
            let (sent, asked) = sent(half).await;
            assert_eq!((sent, asked.len()), (Sent::Not(Why::InPart), 1));
        }
    }

    #[tokio::test]
    async fn it_waits_for_the_field_to_have_the_keyboard_again() {
        let (sent_, asked) = sent(&[NO_FOCUS, NO_FOCUS, IN]).await;
        assert_eq!((sent_, asked.len()), (Sent::In, 3));
        let began = std::time::Instant::now();
        let (sent_, _) = sent(&[NO_FOCUS]).await;
        assert_eq!(sent_, Sent::Not(Why::NoField));
        assert!(began.elapsed() >= FOCUS && began.elapsed() < FOCUS * 4);
        let busy = &[Says(&[r#"{"ok":false,"reason":"busy"}"#]), IN];
        assert_eq!(sent(busy).await.0, Sent::In);
    }

    /// The compositor started again: it is told who this is, once.
    #[tokio::test]
    async fn one_that_forgot_the_bar_is_told_again() {
        let (sent_, asked) = sent(&[NOT_THE_BAR, READY, IN]).await;
        assert_eq!((sent_, asked.len()), (Sent::In, 3));
        assert_eq!(asked[1], r#"{"op":"insert_text_ready"}"#);
        let (sent_, asked) = sent(&[NOT_THE_BAR, READY, NOT_THE_BAR]).await;
        assert_eq!((sent_, asked.len()), (Sent::Not(Why::Refused), 3));
        let (sent_, asked) = sent(&[NOT_THE_BAR]).await;
        assert_eq!((sent_, asked.len()), (Sent::Not(Why::Refused), 2));
    }

    #[tokio::test]
    async fn an_old_compositor_and_one_that_says_no_are_told_apart() {
        let old = &[Says(&[r#"{"ok":false,"error":"unknown variant `insert_text`, expected one of `snapshot`"}"#])];
        assert_eq!(sent(old).await.0, Sent::Unknown);
        for no in [
            &[Says(&[r#"{"ok":false,"reason":"locked"}"#])] as &[_],
            &[Says(&[r#"{"ok":false,"reason":"too_long"}"#])],
            &[Says(&[r#"{"ok":false,"reason":"not_on_layout"}"#])],
            &[Says(&[r#"{"ok":false,"reason":"one not known yet"}"#])],
        ] {
            let (sent, asked) = sent(no).await;
            assert_eq!((sent, asked.len()), (Sent::Not(Why::Refused), 1));
        }
        // Nobody there took anything, and nobody is asked more than it takes.
        let nobody = std::env::temp_dir().join("lume-insert-nobody.sock");
        assert_eq!(send(&nobody, "a", WHOLE).await, Sent::Not(Why::Refused));
        let (path, asked) = compositor(&[IN]);
        assert_eq!(send(&path, &"a".repeat(MOST + 1), WHOLE).await, Sent::Not(Why::Refused));
        // Each of these is two bytes in the line.
        assert_eq!(send(&path, &"\n".repeat(LINE / 2), WHOLE).await, Sent::Not(Why::Refused));
        assert!(asked.lock().unwrap().is_empty());
        assert_eq!(send(&path, &"a".repeat(MOST), WHOLE).await, Sent::In);
    }
}
