// SPDX-License-Identifier: GPL-3.0-only

//! The conversation with polkit's own helper, `polkit-agent-helper-1`, which
//! runs PAM as root and, on success, tells polkitd itself. This agent never
//! checks a password: it relays the helper's prompts to the dialog and the
//! user's answers back, nothing else.
//!
//! The protocol is libpolkit-agent's (`polkitagentsession.c`, polkit 126+):
//! - polkit ≥ 126 starts the helper per connection on
//!   `/run/polkit/agent-helper.socket` (no setuid binary): the agent writes the
//!   user name and the cookie, a line each;
//! - otherwise the agent spawns the setuid helper with the user name as its
//!   only argument and writes the cookie on its stdin (never in argv:
//!   CVE-2015-4625).
//!
//! Then the helper writes lines (escaped as `g_strescape` does):
//! `PAM_PROMPT_ECHO_OFF <text>`, `PAM_PROMPT_ECHO_ON <text>`,
//! `PAM_ERROR_MSG <text>`, `PAM_TEXT_INFO <text>`, and finally `SUCCESS` or
//! `FAILURE`; each prompt waits for one line of answer.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::secret::Secret;

/// The socket of polkit ≥ 126.
pub const HELPER_SOCKET: &str = "/run/polkit/agent-helper.socket";
/// Where distributions install the helper.
pub const HELPER_PATHS: &[&str] = &[
    "/usr/lib/polkit-1/polkit-agent-helper-1",
    "/usr/libexec/polkit-agent-helper-1",
    "/usr/lib/policykit-1/polkit-agent-helper-1",
];
/// The helper reads at most this much of a cookie (`POLKIT_AGENT_MAX_COOKIE`).
const MAX_COOKIE: usize = 4096;
/// No line of the helper is anywhere near this long; one that is ends the talk.
const MAX_LINE: u64 = 16 * 1024;

/// A line from the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// PAM asks something; `echo` is whether the answer may be shown.
    Prompt {
        text: String,
        echo: bool,
    },
    Error(String),
    Info(String),
    Success,
    Failure,
}

/// One line of the helper (without its newline), as libpolkit-agent reads it:
/// unescaped first, then matched by prefix. `None` is a line it does not know,
/// which ends the conversation as a failure.
pub fn parse_line(raw: &str) -> Option<Line> {
    let line = unescape(raw);
    if let Some(s) = line.strip_prefix("PAM_PROMPT_ECHO_OFF ") {
        Some(Line::Prompt {
            text: s.to_string(),
            echo: false,
        })
    } else if let Some(s) = line.strip_prefix("PAM_PROMPT_ECHO_ON ") {
        Some(Line::Prompt {
            text: s.to_string(),
            echo: true,
        })
    } else if let Some(s) = line.strip_prefix("PAM_ERROR_MSG ") {
        Some(Line::Error(s.to_string()))
    } else if let Some(s) = line.strip_prefix("PAM_TEXT_INFO ") {
        Some(Line::Info(s.to_string()))
    } else if line.starts_with("SUCCESS") {
        Some(Line::Success)
    } else if line.starts_with("FAILURE") {
        Some(Line::Failure)
    } else {
        None
    }
}

/// `g_strcompress`: C escapes back to bytes (`\n`, `\t`, `\\`, `\"`, octal
/// `\ooo`; any other escaped character stands for itself).
pub fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&c) = b.get(i) else { break }; // a lone trailing backslash: g_strcompress stops
        match c {
            b'0'..=b'7' => {
                let mut v: u32 = 0;
                let mut n = 0;
                while n < 3 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                    v = v * 8 + u32::from(b[i] - b'0');
                    i += 1;
                    n += 1;
                }
                out.push((v & 0xff) as u8);
                continue;
            }
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `s` can go on one line of the helper's stdin: something, no line
/// break, no NUL, not too long.
pub fn fits_a_line(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.contains(['\n', '\r', '\0'])
}

/// A cookie polkitd could have made: what the helper accepts, printable.
pub fn valid_cookie(cookie: &str) -> bool {
    fits_a_line(cookie, MAX_COOKIE) && cookie.chars().all(|c| c.is_ascii_graphic())
}

/// The two ends of a helper: its output and its input. A spawned helper is
/// killed when this is dropped (and a socket one is closed, which ends it).
pub struct HelperIo {
    pub read: Box<dyn AsyncRead + Unpin + Send>,
    pub write: Box<dyn AsyncWrite + Unpin + Send>,
    _child: Option<tokio::process::Child>,
}

impl HelperIo {
    pub fn new(
        read: impl AsyncRead + Unpin + Send + 'static,
        write: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        HelperIo {
            read: Box::new(read),
            write: Box::new(write),
            _child: None,
        }
    }
}

pub type Connecting<'a> = Pin<Box<dyn Future<Output = io::Result<HelperIo>> + Send + 'a>>;

/// Starts a helper for `user` and `cookie` (the tests have their own).
pub trait Connect: Send + Sync + 'static {
    fn connect<'a>(&'a self, user: &'a str, cookie: &'a str) -> Connecting<'a>;
}

/// The system's helper: the socket when polkit has one, else the setuid binary.
pub struct SystemHelper {
    pub socket: PathBuf,
    pub binaries: Vec<PathBuf>,
}

impl Default for SystemHelper {
    fn default() -> Self {
        SystemHelper {
            socket: PathBuf::from(HELPER_SOCKET),
            binaries: HELPER_PATHS.iter().map(PathBuf::from).collect(),
        }
    }
}

impl Connect for SystemHelper {
    fn connect<'a>(&'a self, user: &'a str, cookie: &'a str) -> Connecting<'a> {
        Box::pin(async move {
            if !fits_a_line(user, 256) || !valid_cookie(cookie) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "bad user or cookie",
                ));
            }
            if self.socket.exists() {
                match tokio::net::UnixStream::connect(&self.socket).await {
                    Ok(stream) => {
                        let (read, mut write) = stream.into_split();
                        write.write_all(user.as_bytes()).await?;
                        write.write_all(b"\n").await?;
                        write.write_all(cookie.as_bytes()).await?;
                        write.write_all(b"\n").await?;
                        write.flush().await?;
                        return Ok(HelperIo::new(read, write));
                    }
                    // As libpolkit-agent: fall back to the setuid helper.
                    Err(e) => log::warn!(
                        "cannot connect to {}: {e}; trying the setuid helper",
                        self.socket.display()
                    ),
                }
            }
            let binary = self.binaries.iter().find(|p| p.exists()).ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "no polkit-agent-helper-1")
            })?;
            let mut child = tokio::process::Command::new(binary)
                .arg(user)
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("no stdin"))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("no stdout"))?;
            stdin.write_all(cookie.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await?;
            Ok(HelperIo {
                read: Box::new(stdout),
                write: Box::new(stdin),
                _child: Some(child),
            })
        })
    }
}

/// What a conversation tells the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Prompt { text: String, echo: bool },
    Error(String),
    Info(String),
}

/// How a conversation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The helper said SUCCESS: it has already told polkitd.
    Success,
    /// FAILURE after an answer: the password (or the account) was refused.
    Refused,
    /// The helper failed, vanished, said something unknown or took too long
    /// before ever asking anything.
    Broken,
}

/// Talks to a helper until it is done: each prompt goes to `events`, and
/// waits for one answer on `answers` (as long as it takes the user); the
/// answer is written with its newline and wiped. After an answer the helper
/// has `reply_timeout` to say something; with no answer pending it may take
/// as long as it likes (a fingerprint reader waits for the finger).
/// Dropping the future closes the helper (the dialog was cancelled).
pub async fn converse(
    io: HelperIo,
    events: mpsc::UnboundedSender<Event>,
    mut answers: mpsc::UnboundedReceiver<Secret>,
    reply_timeout: Duration,
) -> End {
    let HelperIo {
        read,
        mut write,
        _child,
    } = io;
    let mut read = BufReader::new(read);
    let mut answered = false;
    let mut buf = Vec::with_capacity(256);
    loop {
        buf.clear();
        let mut limited = (&mut read).take(MAX_LINE);
        let reading = limited.read_until(b'\n', &mut buf);
        let got = if answered {
            match tokio::time::timeout(reply_timeout, reading).await {
                Ok(r) => r,
                Err(_) => {
                    log::warn!("polkit helper: no reply in {reply_timeout:?}");
                    return End::Broken;
                }
            }
        } else {
            reading.await
        };
        match got {
            Ok(n) if n > 0 && buf.last() == Some(&b'\n') => {}
            _ => return if answered { End::Refused } else { End::Broken },
        }
        buf.pop();
        let raw = String::from_utf8_lossy(&buf);
        let Some(line) = parse_line(&raw) else {
            log::warn!("polkit helper: unknown line");
            return End::Broken;
        };
        match line {
            Line::Success => return End::Success,
            Line::Failure => return if answered { End::Refused } else { End::Broken },
            Line::Error(s) => {
                let _ = events.send(Event::Error(s));
            }
            Line::Info(s) => {
                let _ = events.send(Event::Info(s));
            }
            Line::Prompt { text, echo } => {
                if events.send(Event::Prompt { text, echo }).is_err() {
                    return End::Broken;
                }
                let Some(mut answer) = answers.recv().await else {
                    return End::Broken;
                };
                let wrote = async {
                    write.write_all(answer.as_str().as_bytes()).await?;
                    write.write_all(b"\n").await?;
                    write.flush().await
                }
                .await;
                answer.wipe();
                if wrote.is_err() {
                    return End::Broken;
                }
                answered = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn lines_as_libpolkit_agent_reads_them() {
        assert_eq!(
            parse_line("PAM_PROMPT_ECHO_OFF Password: "),
            Some(Line::Prompt {
                text: "Password: ".into(),
                echo: false
            })
        );
        assert_eq!(
            parse_line("PAM_PROMPT_ECHO_ON Login:"),
            Some(Line::Prompt {
                text: "Login:".into(),
                echo: true
            })
        );
        assert_eq!(
            parse_line("PAM_ERROR_MSG Account locked"),
            Some(Line::Error("Account locked".into()))
        );
        assert_eq!(
            parse_line("PAM_TEXT_INFO Place your finger"),
            Some(Line::Info("Place your finger".into()))
        );
        assert_eq!(parse_line("SUCCESS"), Some(Line::Success));
        assert_eq!(parse_line("FAILURE"), Some(Line::Failure));
        assert_eq!(parse_line("hello"), None);
        assert_eq!(parse_line(""), None);
    }

    #[test]
    fn unescapes_as_g_strcompress() {
        assert_eq!(unescape(r#"a\nb\tc\\d\"e"#), "a\nb\tc\\d\"e");
        assert_eq!(unescape(r"\303\251t\303\251"), "été");
        assert_eq!(unescape(r"x\q"), "xq");
        assert_eq!(unescape("tail\\"), "tail");
        // The prefix is matched after unescaping, as polkit does.
        assert_eq!(
            parse_line(r"PAM_TEXT_INFO two\nlines"),
            Some(Line::Info("two\nlines".into()))
        );
    }

    #[test]
    fn cookies_and_users_stay_on_their_line() {
        assert!(valid_cookie("3-a1b2c3d4-1-abcdef"));
        assert!(!valid_cookie(""));
        assert!(!valid_cookie("abc\nSUCCESS"));
        assert!(!valid_cookie("with space"));
        assert!(!valid_cookie(&"x".repeat(MAX_COOKIE + 1)));
        assert!(fits_a_line("gabriel", 256));
        assert!(!fits_a_line("a\nb", 256));
        assert!(!fits_a_line("a\0b", 256));
    }

    /// A helper played over a pipe: asks once and answers SUCCESS for `good`.
    async fn fake_helper(
        good: &'static str,
        script_before: &'static [&'static str],
    ) -> (HelperIo, tokio::task::JoinHandle<String>) {
        let (agent_side, helper_side) = tokio::io::duplex(4096);
        let (agent_r, agent_w) = tokio::io::split(agent_side);
        let (helper_r, mut helper_w) = tokio::io::split(helper_side);
        let task = tokio::spawn(async move {
            let mut r = BufReader::new(helper_r);
            for l in script_before {
                helper_w.write_all(l.as_bytes()).await.unwrap();
                helper_w.write_all(b"\n").await.unwrap();
            }
            helper_w
                .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
                .await
                .unwrap();
            let mut got = String::new();
            r.read_line(&mut got).await.unwrap();
            let ok = got == format!("{good}\n");
            helper_w
                .write_all(if ok { b"SUCCESS\n" } else { b"FAILURE\n" })
                .await
                .unwrap();
            got
        });
        (HelperIo::new(agent_r, agent_w), task)
    }

    #[tokio::test]
    async fn the_answer_goes_once_with_its_newline() {
        let (io, helper) = fake_helper("right", &["PAM_TEXT_INFO hello"]).await;
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let (ans_tx, ans_rx) = mpsc::unbounded_channel();
        let talk = tokio::spawn(converse(io, ev_tx, ans_rx, Duration::from_secs(5)));
        assert_eq!(ev_rx.recv().await, Some(Event::Info("hello".into())));
        assert_eq!(
            ev_rx.recv().await,
            Some(Event::Prompt {
                text: "Password: ".into(),
                echo: false
            })
        );
        ans_tx.send(Secret::new("right".into())).unwrap();
        assert_eq!(talk.await.unwrap(), End::Success);
        assert_eq!(helper.await.unwrap(), "right\n");
    }

    #[tokio::test]
    async fn a_wrong_answer_is_refused() {
        let (io, _helper) = fake_helper("right", &[]).await;
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let (ans_tx, ans_rx) = mpsc::unbounded_channel();
        let talk = tokio::spawn(converse(io, ev_tx, ans_rx, Duration::from_secs(5)));
        assert!(matches!(ev_rx.recv().await, Some(Event::Prompt { .. })));
        ans_tx.send(Secret::new("wrong".into())).unwrap();
        assert_eq!(talk.await.unwrap(), End::Refused);
    }

    #[tokio::test]
    async fn a_helper_that_dies_before_asking_is_broken() {
        let (agent_side, helper_side) = tokio::io::duplex(64);
        drop(helper_side);
        let (r, w) = tokio::io::split(agent_side);
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
        let (_ans_tx, ans_rx) = mpsc::unbounded_channel();
        assert_eq!(
            converse(HelperIo::new(r, w), ev_tx, ans_rx, Duration::from_secs(5)).await,
            End::Broken
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_helper_silent_after_the_answer_times_out() {
        let (agent_side, helper_side) = tokio::io::duplex(4096);
        let (agent_r, agent_w) = tokio::io::split(agent_side);
        let (_helper_r, mut helper_w) = tokio::io::split(helper_side);
        helper_w
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
            .await
            .unwrap();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let (ans_tx, ans_rx) = mpsc::unbounded_channel();
        let talk = tokio::spawn(converse(
            HelperIo::new(agent_r, agent_w),
            ev_tx,
            ans_rx,
            Duration::from_secs(30),
        ));
        assert!(matches!(ev_rx.recv().await, Some(Event::Prompt { .. })));
        ans_tx.send(Secret::new("pw".into())).unwrap();
        assert_eq!(talk.await.unwrap(), End::Broken);
        drop(helper_w);
    }

    #[tokio::test]
    async fn an_unknown_line_ends_it() {
        let (agent_side, helper_side) = tokio::io::duplex(4096);
        let (agent_r, agent_w) = tokio::io::split(agent_side);
        let (_hr, mut helper_w) = tokio::io::split(helper_side);
        helper_w.write_all(b"GARBAGE\n").await.unwrap();
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
        let (_ans_tx, ans_rx) = mpsc::unbounded_channel();
        assert_eq!(
            converse(
                HelperIo::new(agent_r, agent_w),
                ev_tx,
                ans_rx,
                Duration::from_secs(5)
            )
            .await,
            End::Broken
        );
    }
}
