// SPDX-License-Identifier: GPL-3.0-only
//! The engine, `lume-routined`, over its socket: one line of JSON each way.
//! What a routine says is never written to the log.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cosmic::iced::futures::channel::mpsc::Sender;
use cosmic::iced::futures::{SinkExt, Stream};
use cosmic::widget::icon;
use lume_routines::catalog::Catalog;
use lume_routines::routine::{Routine, Routines, V};
use lume_routines::texts;
use lume_shell_core::{file_watch::watch_file, icons};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use crate::now::Pc;

/// Longer than `try`, which takes 5 s.
const PATIENCE: Duration = Duration::from_secs(12);
/// Between two tries at an engine whose socket is there and does not answer.
const AGAIN: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(30)];

#[derive(Debug, Clone)]
pub enum News {
    Up(Box<Catalog>),
    Down,
    Now(Pc),
    Routines(Routines),
    /// They came, and could not be read.
    Unread,
}

/// Of this window alone: no code of the engine's.
const UNKNOWN: &str = "";

/// Why something was not done, in words, and the version there is now of a
/// routine changed somewhere else.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub code: String,
    pub says: String,
    pub newer: Option<Box<Routine>>,
}

impl Refusal {
    pub fn of(code: &str) -> Refusal {
        Refusal { code: code.into(), says: said(code), newer: None }
    }

    fn failed() -> Refusal {
        Refusal::of("failed")
    }

    /// It was sent, and what came of it is not known.
    pub fn unknown() -> Refusal {
        Refusal { code: UNKNOWN.into(), says: "The routines service didn’t answer. It may have been done.".into(), newer: None }
    }

    pub fn is_unknown(&self) -> bool {
        self.code == UNKNOWN
    }
}

/// An error's code in words.
pub fn said(code: &str) -> String {
    texts::error(code).unwrap_or("Didn’t change").to_string()
}

fn engine() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from).join("lume-routined.sock")
}

/// One of the things a parameter may be: an app, a display.
#[derive(Debug, Clone)]
pub struct Choice {
    pub value: Value,
    pub name: String,
    pub detail: String,
    pub icon: Option<icon::Handle>,
}

pub fn answered(line: &str) -> Result<Value, Refusal> {
    let mut answer: Value = serde_json::from_str(line).map_err(|_| Refusal::unknown())?;
    if answer["ok"] == true {
        return Ok(answer["data"].take());
    }
    let code = answer["code"].as_str().unwrap_or("failed");
    let newer = if code == "stale" { serde_json::from_value(answer["data"].clone()).ok().map(Box::new) } else { None };
    Err(Refusal { newer, ..Refusal::of(code) })
}

fn ask_at(socket: &Path, request: &Value) -> Result<Value, Refusal> {
    let send = || -> std::io::Result<UnixStream> {
        let mut socket = UnixStream::connect(socket)?;
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.set_write_timeout(Some(PATIENCE))?;
        writeln!(socket, "{request}")?;
        Ok(socket)
    };
    let socket = send().map_err(|_| Refusal::failed())?;
    let mut line = String::new();
    BufReader::new(socket).read_line(&mut line).map_err(|_| Refusal::unknown())?;
    answered(&line)
}

async fn away<T: Send + 'static>(work: impl FnOnce() -> Result<T, Refusal> + Send + 'static) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| Err(Refusal::failed()))
}

pub async fn ask(request: Value) -> Result<Value, Refusal> {
    away(move || ask_at(&engine(), &request)).await
}

pub async fn save(routine: Routine) -> Result<Routine, Refusal> {
    let base = routine.rev;
    let mut sent = serde_json::to_value(&routine).map_err(|_| Refusal::failed())?;
    if routine.id.is_empty()
        && let Some(sent) = sent.as_object_mut()
    {
        sent.remove("id");
    }
    let saved = ask(json!({ "cmd": "save", "routine": sent, "base_rev": base })).await?;
    serde_json::from_value(saved).map_err(|_| Refusal::unknown())
}

/// What a parameter of the type `kind` may be, with their icons read.
pub async fn choices(kind: String) -> Result<Vec<Choice>, Refusal> {
    away(move || {
        let list = ask_at(&engine(), &json!({ "cmd": "choices", "type": kind }))?;
        Ok(list.as_array().map(|list| list.iter().filter_map(choice).collect()).unwrap_or_default())
    })
    .await
}

fn choice(of: &Value) -> Option<Choice> {
    let word = |key: &str| of[key].as_str().unwrap_or_default().to_string();
    let icon = of["icon"].as_str().filter(|name| !name.is_empty()).and_then(|name| {
        let path = Path::new(name);
        if path.is_absolute() { path.exists().then(|| path.to_path_buf()) } else { icons::lookup(name) }
    });
    Some(Choice {
        value: of.get("value")?.clone(),
        name: Some(word("name")).filter(|name| !name.is_empty())?,
        detail: word("detail"),
        icon: icon.map(icon::from_path),
    })
}

/// What the engine says as it happens, for as long as the window is open.
pub fn engine_news() -> impl Stream<Item = News> {
    cosmic::iced::stream::channel(8, async |mut out: Sender<News>| {
        let mut pause = AGAIN[0];
        loop {
            if session(&mut out).await {
                pause = AGAIN[0];
            }
            if out.send(News::Down).await.is_err() {
                return;
            }
            // It may be starting. With no socket, until there is one.
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(AGAIN[1]);
            let socket = engine();
            if let Err(e) = watch_file(socket.clone(), move || !socket.exists()).await {
                log::warn!("waiting for lume-routined: {e}");
            }
        }
    })
}

/// Until the engine goes away; whether it was there.
async fn session(out: &mut Sender<News>) -> bool {
    let hello = match ask(json!({ "cmd": "hello", "v": V })).await {
        Ok(hello) => hello,
        Err(_) => return false,
    };
    // By itself, or beside the engine's version.
    let catalog = hello.get("catalog").unwrap_or(&hello).clone();
    let Some(catalog) = serde_json::from_value::<Catalog>(catalog).ok().filter(|catalog| catalog.v == V) else {
        log::warn!("lume-routined's catalog is of another version");
        return false;
    };
    let Ok(mut socket) = tokio::net::UnixStream::connect(engine()).await else { return false };
    if socket.write_all(b"{\"cmd\":\"watch\"}\n").await.is_err() || out.send(News::Up(Box::new(catalog))).await.is_err() {
        return false;
    }
    let mut lines = tokio::io::BufReader::new(socket).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(news) = event(&line)
            && out.send(news).await.is_err()
        {
            break;
        }
    }
    true
}

fn event(line: &str) -> Option<News> {
    let mut line: Value = serde_json::from_str(line).ok()?;
    let data = line["data"].take();
    match line["event"].as_str()? {
        "state" => serde_json::from_value::<Pc>(data).ok().filter(|pc| pc.v == V).map(News::Now),
        "routines" => Some(serde_json::from_value::<Routines>(data).ok().filter(|all| all.v == V).map_or(News::Unread, News::Routines)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_what_was_asked_or_why_not() {
        assert_eq!(answered(r#"{"ok":true,"data":{"paused":true}}"#), Ok(json!({ "paused": true })));
        assert_eq!(answered(r#"{"ok":false,"code":"in_use"}"#).unwrap_err().says, said("in_use"));
        // A code of a newer engine is still a no.
        let later = answered(r#"{"ok":false,"code":"later","error":"x"}"#).unwrap_err();
        assert!(!later.is_unknown() && later.says == said("failed"));
        for line in ["", "no"] {
            assert!(answered(line).unwrap_err().is_unknown(), "{line}");
        }
        let all: Value = serde_json::from_str(include_str!("../tests/contrato/routines.json")).unwrap();
        let stale = json!({ "ok": false, "code": "stale", "data": all["routines"][0] }).to_string();
        assert_eq!(answered(&stale).unwrap_err().newer.map(|r| r.rev), Some(4));
    }

    #[test]
    fn what_the_engine_tells_is_read() {
        let routines = include_str!("../tests/contrato/routines.json");
        let line = |event: &str, data: &str| format!(r#"{{"event":"{event}","data":{data}}}"#);
        assert!(matches!(event(&line("routines", routines)), Some(News::Routines(all)) if all.routines.len() == 1));
        assert!(matches!(event(&line("state", include_str!("../tests/contrato/state-pc.json"))), Some(News::Now(_))));
        assert!(event(&line("another", "{}")).is_none());
        assert!(matches!(event(&line("routines", r#"{"v":9}"#)), Some(News::Unread)));
    }
}
