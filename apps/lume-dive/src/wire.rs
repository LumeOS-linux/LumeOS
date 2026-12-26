// SPDX-License-Identifier: GPL-3.0-or-later
//! What the HUD writes to the socket of `lume-dived` and reads of its answers. Only the protocol and tokio, so that the
//! tests of the daemon run this very code against it.

use std::path::Path;
use std::time::Duration;

use lume_dive_core::protocol::{Beside, ClientRequest, DaemonReply, DivePhase, DiveStatus};
use lume_dive_core::question::NOT_COUNTED;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

/// How long a stop waits for the prompt it is for to be written. A socket that takes none for so long takes no stop either.
const WRITTEN_WITHIN: Duration = Duration::from_secs(1);

pub(crate) fn busy(status: &DiveStatus) -> bool {
    matches!(status.phase, DivePhase::Thinking | DivePhase::Guiding | DivePhase::Acting) || status.lease_active
}

async fn write(sock: &Path, req: &ClientRequest, beside: Beside) -> Result<UnixStream, String> {
    let mut stream = UnixStream::connect(sock).await.map_err(|e| format!("lume-dived offline ({}): {e}", sock.display()))?;
    let mut payload = beside.line(req).map_err(|e| e.to_string())?;
    payload.push('\n');
    stream.write_all(payload.as_bytes()).await.map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Sends `req` and waits for no answer.
pub(crate) async fn tell(sock: &Path, req: &ClientRequest) -> Result<(), String> {
    write(sock, req, Beside::default()).await.map(drop)
}

/// How long the daemon may take to write down that the user understood, and to turn the Dive on: before that it waits for lume-comp to listen.
const UNDERSTOOD_WITHIN: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 3000 });
const ON_WITHIN: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 10_000 });

const NO_ANSWER: &str = "lume-dived went away before it answered";

/// Sends `req` and reads whether it was done. No answer in time, or a part of one, is none.
async fn done(sock: &Path, req: &ClientRequest, within: Duration) -> Result<(), String> {
    let asks = async {
        let mut line = String::new();
        BufReader::new(write(sock, req, Beside::default()).await?).read_line(&mut line).await.map_err(|e| e.to_string())?;
        Ok::<_, String>(line)
    };
    let line = tokio::time::timeout(within, asks).await.unwrap_or_else(|_| Err(NO_ANSWER.into()))?;
    match serde_json::from_str::<DaemonReply>(line.trim()) {
        Ok(reply) if reply.ok => Ok(()),
        Ok(reply) => Err(reply.error.unwrap_or_else(|| "lume-dived turned it down".into())),
        Err(_) => Err(NO_ANSWER.into()),
    }
}

/// The user understood the text `told`, and turns the Dive on with the same click. The daemon reads each connection by itself: the second request
/// was turned down where it was read first, so it goes once the daemon said yes to the first.
pub(crate) async fn understood(sock: &Path, told: u32) -> Result<(), String> {
    done(sock, &ClientRequest::Understood { told }, UNDERSTOOD_WITHIN).await?;
    done(sock, &ClientRequest::SetControl { on: true }, ON_WITHIN).await
}

/// How long a yes waits to be told whether it counts. The daemon asks `lume-comp`, which has two seconds for it.
const COUNTED_WITHIN: Duration = Duration::from_secs(4);

/// Sends a yes, and waits until it is known whether it counts.
pub(crate) async fn says_yes(sock: &Path, req: &ClientRequest) -> Result<(), String> {
    tokio::time::timeout(COUNTED_WITHIN, answered(write(sock, req, Beside::default()).await?)).await.map_err(|_| NOT_COUNTED.to_string())??;
    Ok(())
}

async fn answered(stream: UnixStream) -> Result<DaemonReply, String> {
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).await.map_err(|e| e.to_string())?;
    if line.trim().is_empty() {
        return Err(NO_ANSWER.into());
    }
    let reply: DaemonReply = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
    if reply.ok { Ok(reply) } else { Err(reply.error.unwrap_or_else(|| "lume-dived turned it down".into())) }
}

/// Sends a prompt, says through `written` that it is on its way, and waits for the answer. The daemon answers once the turn
/// began, which may take seconds while the Dive wakes up. Returns the turn, if it runs by then.
pub(crate) async fn ask(sock: &Path, req: &ClientRequest, beside: Beside, written: watch::Sender<bool>) -> Result<Option<u64>, String> {
    let stream = write(sock, req, beside).await?;
    written.send_replace(true);
    let reply = answered(stream).await?;
    Ok(reply.turn.filter(|_| reply.status.as_ref().is_some_and(busy)))
}

/// Sends what ends a prompt, one after the other, and only once that prompt was written or will not be: each goes by a
/// connection of its own, and a stop that is read before the prompt stops nothing. `beside` says when the button was pressed, or
/// for which turn alone they are.
pub(crate) async fn end(sock: &Path, prompt: Option<watch::Receiver<bool>>, asks: Vec<ClientRequest>, beside: Beside) -> Result<(), String> {
    if let Some(mut prompt) = prompt {
        let _ = tokio::time::timeout(WRITTEN_WITHIN, prompt.wait_for(|written| *written)).await;
    }
    let mut said = Ok(());
    for ask in asks {
        said = said.and(write(sock, &ask, beside).await.map(drop));
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_prompt() -> ClientRequest {
        ClientRequest::Prompt { text: "rola".into(), mode: None, engine: None }
    }

    /// A daemon that says nothing, or goes away, took no yes.
    #[tokio::test]
    async fn a_yes_waits_to_be_told_whether_it_counts() {
        let sock = std::env::temp_dir().join(format!("lume-dive-yes-{}.sock", std::process::id()));
        let yes = ClientRequest::Answer { id: 1, go: true, at: None };
        for (answer, said) in [("{\"ok\":true}\n", Ok(())), ("{\"ok\":false,\"error\":\"not counted: program\"}\n", Err("not counted: program")), ("", Err("lume-dived went away before it answered"))] {
            let _ = std::fs::remove_file(&sock);
            let listener = tokio::net::UnixListener::bind(&sock).unwrap();
            let daemon = async {
                let (stream, _) = listener.accept().await.unwrap();
                let (read, mut write) = stream.into_split();
                BufReader::new(read).lines().next_line().await.unwrap().unwrap();
                write.write_all(answer.as_bytes()).await.unwrap();
            };
            let (got, ()) = tokio::join!(says_yes(&sock, &yes), daemon);
            assert_eq!(got, said.map_err(String::from));
        }
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn what_the_daemon_answers_to_a_prompt_is_read() {
        let status = |phase| serde_json::to_string(&DaemonReply { turn: Some(4), ..DaemonReply::ok_status(DiveStatus { phase, ..DiveStatus::default() }) }).unwrap() + "\n";
        for (i, (answer, said)) in [
            (status(DivePhase::Thinking), Ok(Some(4))),
            (status(DivePhase::Idle), Ok(None)),
            ("{\"ok\":true}\n".into(), Ok(None)),
            ("{\"ok\":false,\"error\":\"ainda está começando\"}\n".into(), Err("ainda está começando".to_string())),
            (String::new(), Err("lume-dived went away before it answered".to_string())),
        ]
        .into_iter()
        .enumerate()
        {
            let sock = std::env::temp_dir().join(format!("lume-dive-ask-{}-{i}.sock", std::process::id()));
            let _ = std::fs::remove_file(&sock);
            let listener = tokio::net::UnixListener::bind(&sock).unwrap();
            let daemon = async {
                let (stream, _) = listener.accept().await.unwrap();
                let (read, mut write) = stream.into_split();
                let asked = BufReader::new(read).lines().next_line().await.unwrap().unwrap();
                write.write_all(answer.as_bytes()).await.unwrap();
                asked
            };
            let prompt = a_prompt();
            let (written, was) = watch::channel(false);
            let (got, asked) = tokio::join!(ask(&sock, &prompt, Beside { asked_ms: Some(77), of_turn: None }, written), daemon);
            assert_eq!(got, said, "{answer:?}");
            assert!(*was.borrow(), "{answer:?}");
            assert!(asked.contains("\"op\":\"prompt\"") && asked.contains("\"asked_ms\":77") && !asked.contains("of_turn"), "{asked}");
            let _ = std::fs::remove_file(&sock);
        }
        let nowhere = Path::new("/nowhere/lume-dive.sock");
        let (written, was) = watch::channel(false);
        assert!(ask(nowhere, &a_prompt(), Beside::default(), written).await.is_err_and(|err| err.contains("offline")));
        assert!(!*was.borrow(), "it never went out");
    }

    /// The prompt is still to be written when the button is pressed.
    #[tokio::test]
    async fn a_stop_goes_out_only_after_the_prompt_was_written() {
        let sock = std::env::temp_dir().join(format!("lume-dive-end-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let (written, was) = watch::channel(false);
        let there = sock.clone();
        let stop = tokio::spawn(async move { end(&there, Some(was), vec![ClientRequest::Stop], Beside { asked_ms: Some(5), of_turn: Some(9) }).await });
        assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err(), "it waits");
        written.send_replace(true);
        let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("then it goes").unwrap();
        let line = BufReader::new(stream).lines().next_line().await.unwrap().unwrap();
        assert!(line.contains("\"op\":\"stop\"") && line.contains("\"of_turn\":9") && line.contains("\"asked_ms\":5"), "{line}");
        assert_eq!(stop.await.unwrap(), Ok(()));
        // a prompt that will never be written keeps nobody waiting
        let (written, was) = watch::channel(false);
        drop(written);
        let began = std::time::Instant::now();
        assert_eq!(end(&sock, Some(was), vec![ClientRequest::Stop], Beside::default()).await, Ok(()));
        assert!(began.elapsed() < WRITTEN_WITHIN);
        let _ = std::fs::remove_file(&sock);
    }
}
