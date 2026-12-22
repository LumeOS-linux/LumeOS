//! Asking a process to end. The signals are scripts/procmon.py's to send, as
//! the island's are: it reads the processes again at that moment, refuses what
//! the session cannot lose and pins each one with a pidfd. It runs for the one
//! request.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use super::Id;
use crate::procmon::{Options, SignalReply};

/// Reading every process twice takes it a tenth of a second.
const PATIENCE: Duration = Duration::from_secs(8);

/// What to end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// An app, by where each of its trees starts: its main processes are
    /// asked, or all of it is ended.
    App(Vec<Id>),
    Process(Id),
}

impl What {
    fn requests(&self, force: bool) -> Vec<serde_json::Value> {
        let sig = if force { "KILL" } else { "TERM" };
        match self {
            What::App(roots) => roots
                .iter()
                .enumerate()
                .map(|(i, id)| serde_json::json!({"op": "signal", "id": i, "sig": sig, "group": id.key()}))
                .collect(),
            What::Process(id) => {
                vec![serde_json::json!({"op": "signal", "id": 0, "sig": sig, "targets": [[id.pid, id.start]]})]
            }
        }
    }
}

/// Asks (SIGTERM) or, with `force`, ends at once (SIGKILL). What went wrong,
/// in words, when nothing could be ended.
pub async fn quit(what: What, force: bool) -> Result<(), String> {
    let options = Options::default();
    let requests = what.requests(force);
    let mut command = Command::new("python3");
    command.arg("-I").arg(options.resolved_script()).args(["--interval", "3600"]);
    if options.dry_run {
        command.arg("--dry-run");
    }
    if !options.only.is_empty() {
        command.args(["--only", &options.only]);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
    let failed = |err: &dyn std::fmt::Display| {
        log::warn!("proctable: quit: {err}");
        "The request could not be sent.".to_string()
    };
    let work = async {
        let mut child = command.spawn()?;
        let mut stdin = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
        let mut lines = BufReader::new(child.stdout.take().ok_or(std::io::ErrorKind::BrokenPipe)?).lines();
        for r in &requests {
            stdin.write_all(format!("{r}\n").as_bytes()).await?;
        }
        stdin.flush().await?;
        let mut replies = Vec::with_capacity(requests.len());
        while replies.len() < requests.len() {
            let Some(line) = lines.next_line().await? else { break };
            if let Some(reply) = reply(&line) {
                replies.push(reply);
            }
        }
        // Its end is the end of its input.
        drop(stdin);
        let _ = child.wait().await;
        Ok::<_, std::io::Error>(replies)
    };
    match tokio::time::timeout(PATIENCE, work).await {
        Ok(Ok(replies)) if replies.len() == requests.len() => verdict(&replies),
        // It ended half way: what it did not answer for may not be done.
        Ok(Ok(replies)) => Err(failed(&format!("{} of {} answers", replies.len(), requests.len()))),
        Ok(Err(err)) => Err(failed(&err)),
        Err(err) => Err(failed(&err)),
    }
}

fn reply(line: &str) -> Option<SignalReply> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value.get("ev")? != "signal" {
        return None;
    }
    serde_json::from_value(value).ok()
}

/// One part that ended, or had ended already, is enough: the rest of an app
/// may be another user's.
fn verdict(replies: &[SignalReply]) -> Result<(), String> {
    let any = |f: fn(&SignalReply) -> bool| replies.iter().any(f);
    // One gone and another refused is not an app that ended.
    let over = |r: &SignalReply| {
        !r.gone.is_empty() && r.denied.is_empty() && r.protected.is_empty() && r.failed.is_empty()
    };
    if any(|r| !r.sent.is_empty()) || replies.iter().all(over) {
        Ok(())
    } else if any(|r| !r.protected.is_empty()) {
        Err("Your session needs it to keep running.".into())
    } else if any(|r| !r.denied.is_empty()) {
        Err("It belongs to another user.".into())
    } else {
        Err("It could not be quit.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_asked_by_its_trees_and_a_process_by_itself() {
        let id = Id { pid: 9, start: 70 };
        let r = What::App(vec![id, Id { pid: 10, start: 71 }]).requests(false);
        assert_eq!((r.len(), &r[1]["group"], &r[0]["sig"]), (2, &"10:71".into(), &"TERM".into()));
        let r = What::Process(id).requests(true);
        assert_eq!((r.len(), &r[0]["targets"][0][1], &r[0]["sig"]), (1, &70.into(), &"KILL".into()));
    }

    #[test]
    fn what_came_of_it_is_told() {
        let of = |s: &str| verdict(&[reply(s).unwrap()]);
        let line = |part: &str, pids: &str| {
            let mut v = serde_json::json!({"ev": "signal", "id": 0, "sig": "TERM", "sent": [], "gone": [], "denied": [], "protected": [], "failed": [], "dry": false});
            v[part] = serde_json::from_str(pids).unwrap();
            v.to_string()
        };
        assert_eq!(of(&line("sent", "[9]")), Ok(()));
        assert_eq!(of(&line("gone", "[9]")), Ok(()));
        let mut half: serde_json::Value = serde_json::from_str(&line("gone", "[9]")).unwrap();
        half["denied"] = serde_json::json!([10]);
        assert!(of(&half.to_string()).unwrap_err().contains("user"));
        assert!(of(&line("protected", "[9]")).unwrap_err().contains("session"));
        assert!(of(&line("denied", "[9]")).unwrap_err().contains("user"));
        assert!(of(&line("sent", "[]")).is_err());
        assert_eq!(reply(r#"{"ev":"sample"}"#), None);
        assert_eq!(reply("x"), None);
    }
}
